//! The downloaded source of a company card, independent of its local enhancements.
use super::{Config, IProfiles};
use crate::core::validate::CoreConfigValidator;
use crate::utils::{dirs, help};
use anyhow::{Context as _, Result, anyhow, ensure};
use parking_lot::Mutex;
use serde_yaml_ng::{Mapping, Value};
use smartstring::alias::String as SmartString;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{ErrorKind, Read as _, Write as _},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant, SystemTime},
};

fn named(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.trim().is_empty())
}

fn source_nodes(text: &str) -> Result<String> {
    // Parser errors can contain subscription content. Keep diagnostics independent of the payload.
    let mut map = serde_yaml_ng::from_str(text)
        .ok()
        .and_then(|value| help::merged_mapping(value).ok())
        .ok_or_else(|| anyhow!("Invalid managed subscription YAML"))?;
    let mut projection = Mapping::new();
    match map.remove("proxies") {
        Some(Value::Sequence(mut nodes)) => {
            ensure!(
                nodes
                    .iter()
                    .all(|node| named(node.get("name")) && named(node.get("type"))),
                "Invalid managed subscription proxy entry"
            );
            // A dialer group can come from local enhancements. Only references inside the node set
            // are meaningful before generating the runtime profile.
            let names: HashSet<String> = nodes
                .iter()
                .filter_map(|node| node["name"].as_str().map(str::to_owned))
                .collect();
            for node in &mut nodes {
                if node
                    .get("dialer-proxy")
                    .and_then(Value::as_str)
                    .is_some_and(|dialer| !names.contains(dialer))
                    && let Some(mapping) = node.as_mapping_mut()
                {
                    mapping.remove("dialer-proxy");
                }
            }
            projection.insert("proxies".into(), Value::Sequence(nodes));
        }
        None | Some(Value::Null) => {}
        _ => anyhow::bail!("Invalid managed subscription proxies"),
    }
    match map.remove("proxy-providers") {
        Some(Value::Mapping(providers)) => {
            ensure!(
                providers
                    .iter()
                    .all(|(name, provider)| named(Some(name)) && named(provider.get("type"))),
                "Invalid managed subscription provider entry"
            );
            projection.insert("proxy-providers".into(), Value::Mapping(providers));
        }
        None | Some(Value::Null) => {}
        _ => anyhow::bail!("Invalid managed subscription providers"),
    }
    ensure!(
        !projection.is_empty(),
        "Missing managed subscription proxies or providers"
    );
    serde_yaml_ng::to_string(&projection).map_err(|_| anyhow!("Invalid managed subscription nodes"))
}

async fn selected_binary() -> Result<PathBuf> {
    CoreConfigValidator::subscription_binary(&Config::verge().await.data_arc().get_valid_clash_core())
}

pub(super) async fn validated_download(text: SmartString) -> Result<SmartString> {
    let (text, nodes) = tokio::task::spawn_blocking(move || {
        let nodes = source_nodes(&text)?;
        Ok::<_, anyhow::Error>((text, nodes))
    })
    .await??;
    ensure!(
        CoreConfigValidator::accepts_subscription_nodes(
            &selected_binary().await?,
            &dirs::app_home_dir()?,
            nodes.as_bytes()
        )
        .await?,
        "Managed subscription nodes rejected by the core"
    );
    Ok(text)
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, i64, i64),
}

impl FileStamp {
    fn from(metadata: &fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            #[cfg(unix)]
            identity: (metadata.ino(), metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

// Some filesystems have coarse (or preserved) timestamps. Recheck even an unchanged stamp eventually.
const MAX_STAMP_AGE: Duration = Duration::from_secs(3600);
#[derive(PartialEq, Eq)]
struct ValidationStamp {
    source: FileStamp,
    core: FileStamp,
    binary: PathBuf,
}
static HEALTHY: LazyLock<Mutex<HashMap<PathBuf, (ValidationStamp, Instant)>>> = LazyLock::new(Mutex::default);

// Writers and activation acknowledgements share PROFILE_WRITE_LOCK. A health snapshot is read-only:
// observing a different selection must never acknowledge a newer commit.
static PENDING: Mutex<Option<SmartString>> = Mutex::new(None);

pub(crate) fn source_committed(current: Option<&SmartString>, uid: &str) {
    if let Some(current) = current.filter(|current| current.as_str() == uid) {
        *PENDING.lock() = Some(current.clone());
    }
}

pub(crate) fn activation_pending(current: Option<&SmartString>) -> bool {
    current.is_some_and(|current| PENDING.lock().as_ref() == Some(current))
}

pub(crate) fn clear_pending_activation() {
    *PENDING.lock() = None;
}

fn source_path(file: &str) -> Result<PathBuf> {
    IProfiles::validate_profile_file(file)?;
    Ok(dirs::app_profiles_dir()?.join(file))
}

fn open_source(path: &Path, for_write: bool) -> Result<Option<File>> {
    let dir = path.parent().context("Missing managed subscription directory")?;
    if for_write {
        fs::create_dir_all(dir)?;
    }
    for (entry, directory) in [(dir, true), (path, false)] {
        match fs::symlink_metadata(entry) {
            Ok(meta) => {
                ensure!(
                    if directory { meta.is_dir() } else { meta.is_file() },
                    "Unexpected managed subscription file type"
                );
                ensure!(
                    directory || !for_write || !meta.permissions().readonly(),
                    "Managed subscription is read-only"
                );
            }
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    match File::options().read(true).write(for_write).open(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

enum Inspection {
    Known(bool),
    Check(Option<ValidationStamp>, String),
}

fn inspect(path: &Path, binary: &Path) -> Result<Inspection> {
    let Some(mut file) = open_source(path, false)? else {
        HEALTHY.lock().remove(path);
        return Ok(Inspection::Known(false));
    };
    let stamp = FileStamp::from(&file.metadata()?)
        .zip(FileStamp::from(&fs::metadata(binary)?))
        .map(|(source, core)| ValidationStamp {
            source,
            core,
            binary: binary.to_owned(),
        });
    if let Some(stamp) = &stamp
        && HEALTHY
            .lock()
            .get(path)
            .is_some_and(|(last, at)| last == stamp && at.elapsed() < MAX_STAMP_AGE)
    {
        return Ok(Inspection::Known(true));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let nodes = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| source_nodes(text).ok());
    Ok(match nodes {
        Some(nodes) => Inspection::Check(stamp, nodes),
        None => Inspection::Known(false),
    })
}

async fn healthy_at(path: &Path, binary: &Path, home: &Path) -> Result<bool> {
    let inspection = {
        let (path, binary) = (path.to_owned(), binary.to_owned());
        tokio::task::spawn_blocking(move || inspect(&path, &binary)).await??
    };
    let (stamp, nodes) = match inspection {
        Inspection::Known(result) => return Ok(result),
        Inspection::Check(stamp, nodes) => (stamp, nodes),
    };
    let accepted = CoreConfigValidator::accepts_subscription_nodes(binary, home, nodes.as_bytes()).await?;
    if let Some(stamp) = stamp.filter(|_| accepted) {
        let mut cache = HEALTHY.lock();
        cache.retain(|_, (_, at)| at.elapsed() < MAX_STAMP_AGE);
        cache.insert(path.to_owned(), (stamp, Instant::now()));
    }
    Ok(accepted)
}

pub(crate) async fn is_healthy(file: Option<&str>) -> Result<bool> {
    let Some(file) = file else { return Ok(false) };
    healthy_at(&source_path(file)?, &selected_binary().await?, &dirs::app_home_dir()?).await
}

pub(super) struct SourceReplacement {
    path: PathBuf,
    previous: Option<tempfile::TempPath>,
    pending: bool,
}

impl SourceReplacement {
    fn write(path: PathBuf, text: &str) -> Result<Self> {
        // Atomic replacement alone would overwrite a read-only (or unreadable) original on Unix.
        let original = open_source(&path, true)?;
        let dir = path.parent().context("Missing subscription directory")?;
        let mut next = tempfile::NamedTempFile::new_in(dir)?;
        next.write_all(text.as_bytes())?;
        next.flush()?;
        let previous = if let Some(mut original) = original {
            let permissions = original.metadata()?.permissions();
            let mut backup = tempfile::NamedTempFile::new_in(dir)?;
            std::io::copy(&mut original, &mut backup)?;
            backup.as_file().set_permissions(permissions.clone())?;
            next.as_file().set_permissions(permissions)?;
            Some(backup.into_temp_path())
        } else {
            None
        };
        next.persist(&path)?;
        HEALTHY.lock().remove(&path);
        Ok(Self {
            path,
            previous,
            pending: true,
        })
    }

    fn restore(&mut self) -> Result<()> {
        if let Some(previous) = &self.previous {
            fs::rename(previous, &self.path)?;
        } else {
            fs::remove_file(&self.path)?;
        }
        self.pending = false;
        Ok(())
    }

    pub(super) fn finish(mut self, index: Result<()>) -> Result<()> {
        if let Err(error) = index {
            self.restore()
                .with_context(|| format!("Managed profile index failed ({error}); source rollback failed"))?;
            return Err(error);
        }
        self.pending = false;
        Ok(())
    }
}

impl Drop for SourceReplacement {
    fn drop(&mut self) {
        if self.pending {
            // Covers task cancellation while the index write was pending.
            let _ = self.restore();
        }
    }
}

pub(super) async fn replace(file: &str, text: SmartString) -> Result<SourceReplacement> {
    let path = source_path(file)?;
    tokio::task::spawn_blocking(move || SourceReplacement::write(path, &text)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_source_validates_merged_subscription_sections_not_just_root_keys() {
        for valid in [
            "base: &base {proxies: [{type: direct, name: Office}]}\n<<: *base",
            "proxy-providers: {office: {type: http, url: 'https://example.test/nodes'}}",
            "proxies: []",
            "proxy-providers: {}",
        ] {
            assert!(source_nodes(valid).is_ok());
        }
        for invalid in [
            "",
            "-",
            "{}",
            "message: error",
            "proxies: null",
            "proxies: false",
            "proxies: [null]",
            "proxy-providers: []",
            "proxy-providers: {office: null}",
            "proxies: []\nother: {<<: [123]}",
        ] {
            assert!(source_nodes(invalid).is_err());
        }
    }

    #[test]
    fn failed_index_restores_the_exact_previous_source_or_its_absence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("card.yaml");
        for original in [None, Some(&b"original \xff\x00"[..])] {
            if let Some(bytes) = original {
                fs::write(&path, bytes)?;
            }
            let replace = SourceReplacement::write(path.clone(), "new nodes")?;
            assert_eq!(fs::read(&path)?, b"new nodes");
            assert!(replace.finish(Err(anyhow!("index save failed"))).is_err());
            if let Some(bytes) = original {
                assert_eq!(fs::read(&path)?, bytes);
            } else {
                assert!(!path.try_exists()?);
            }
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires the runnable bundled mihomo; ordinary CI has only a packaging placeholder"]
    async fn bundled_core_checks_node_fields_without_raw_rules_or_local_groups() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("card.yaml");
        let binary = CoreConfigValidator::subscription_binary("verge-mihomo")?;
        fs::write(
            &path,
            "proxies: [{type: direct, name: Office, dialer-proxy: LocalGroup}]\nrules: [MISSING-RUNTIME-ENHANCEMENT]",
        )?;
        assert!(healthy_at(&path, &binary, dir.path()).await?);
        for protocol in ["not-a-protocol", "ss"] {
            fs::write(&path, format!("proxies: [{{type: {protocol}, name: Office}}]"))?;
            assert!(!healthy_at(&path, &binary, dir.path()).await?);
        }
        Ok(())
    }

    #[test]
    fn managed_source_rechecks_changed_files_and_distinguishes_io_failures() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("card.yaml");
        let binary_stamp = dir.path().join("validator-stamp");
        fs::write(&binary_stamp, b"only metadata is inspected")?;
        assert!(matches!(inspect(&path, &binary_stamp)?, Inspection::Known(false)));
        fs::write(&path, b"proxies: []")?;
        let Inspection::Check(Some(stamp), _) = inspect(&path, &binary_stamp)? else {
            anyhow::bail!("Expected node validation for an unseen source");
        };
        HEALTHY.lock().insert(path.clone(), (stamp, Instant::now()));
        assert!(matches!(inspect(&path, &binary_stamp)?, Inspection::Known(true)));
        fs::write(&path, b"proxies: \xff\xff")?;
        assert!(matches!(inspect(&path, &binary_stamp)?, Inspection::Known(false)));
        let permissions = path.metadata()?.permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly)?;
        assert!(open_source(&path, true).is_err());
        fs::set_permissions(&path, permissions)?;
        fs::remove_file(&path)?;
        fs::create_dir(&path)?;
        assert!(inspect(&path, &binary_stamp).is_err());
        #[cfg(unix)]
        {
            let link = dir.path().join("link.yaml");
            std::os::unix::fs::symlink(&path, &link)?;
            assert!(inspect(&link, &binary_stamp).is_err());
        }
        Ok(())
    }
}
