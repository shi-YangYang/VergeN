//! Tauri resolves the bundled executable and arguments but does not expose a Unix pre-exec hook.
use shared_child::SharedChild;
use std::{
    io::{self, BufReader, PipeReader, PipeWriter},
    os::unix::process::{CommandExt as _, ExitStatusExt as _},
    process::Command,
    sync::Arc,
    thread,
};
use tauri::async_runtime::{Receiver, Sender, channel};
use tauri_plugin_shell::process::{CommandEvent, TerminatedPayload};

#[derive(Debug)]
pub struct CommandChild {
    inner: Arc<SharedChild>,
    // Like the Tauri child handle, dropping this handle closes the child's stdin.
    _stdin: PipeWriter,
}

impl CommandChild {
    pub fn pid(&self) -> u32 {
        self.inner.id()
    }

    pub fn kill(self) -> io::Result<()> {
        self.inner.kill()
    }
}

pub(super) fn spawn(mut command: Command) -> io::Result<(Receiver<CommandEvent>, CommandChild)> {
    let (stdin, input) = io::pipe()?;
    let (stdout, out) = io::pipe()?;
    let (stderr, err) = io::pipe()?;
    command.stdin(stdin).stdout(out).stderr(err);
    #[cfg(target_os = "linux")]
    let exec = prepare_linux_exec(&command)?;
    #[cfg(not(target_os = "linux"))]
    let exec = || Ok(()); // Let std perform its usual exec on macOS.
    // SAFETY: only async-signal-safe umask and (on Linux) execv run after fork.
    unsafe {
        command.pre_exec(move || {
            libc::umask(0o077);
            exec()
        });
    }
    let child = Arc::new(SharedChild::spawn(&mut command)?);
    drop(command);
    let (tx, rx) = channel(1);
    let out = forward_lines(stdout, tx.clone(), CommandEvent::Stdout);
    let err = forward_lines(stderr, tx.clone(), CommandEvent::Stderr);
    let waiter = Arc::clone(&child);
    thread::spawn(move || {
        let status = waiter.wait();
        // Sidecar consumers stop on Terminated; deliver both final log lines first.
        let _ = out.join();
        let _ = err.join();
        let event = match status {
            Ok(status) => CommandEvent::Terminated(TerminatedPayload {
                code: status.code(),
                signal: status.signal(),
            }),
            Err(error) => CommandEvent::Error(error.to_string()),
        };
        let _ = tx.blocking_send(event);
    });
    Ok((
        rx,
        CommandChild {
            inner: child,
            _stdin: input,
        },
    ))
}

#[cfg(target_os = "linux")]
fn prepare_linux_exec(command: &Command) -> io::Result<impl Fn() -> io::Result<()> + 'static> {
    use std::{ffi::CString, iter, os::unix::ffi::OsStrExt as _, ptr, sync::atomic::AtomicPtr};
    // Tauri supplies an absolute executable and the Unix sidecar inherits our environment.
    // With pre_exec, Rust uses execvp instead of posix_spawnp; glibc's execvp would
    // interpret an invalid executable as a shell script. Prepare argv for direct execv.
    let args = iter::once(command.get_program())
        .chain(command.get_args())
        .map(|arg| CString::new(arg.as_bytes()))
        .collect::<Result<Vec<_>, _>>()?;
    let argv: Vec<_> = args
        .iter()
        .map(|arg| AtomicPtr::new(arg.as_ptr().cast_mut()))
        .chain([AtomicPtr::new(ptr::null_mut())])
        .collect();
    Ok(move || {
        // SAFETY: AtomicPtr has the layout of a pointer; argv is null-terminated
        // and args owns all of its C strings for the entire call.
        unsafe { libc::execv(args[0].as_ptr(), argv.as_ptr().cast()) };
        Err(io::Error::last_os_error())
    })
}

fn forward_lines(
    pipe: PipeReader,
    tx: Sender<CommandEvent>,
    event: fn(Vec<u8>) -> CommandEvent,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        loop {
            let mut line = Vec::new();
            match tauri::utils::io::read_line(&mut reader, &mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let _ = tx.blocking_send(event(line));
                }
                Err(error) => {
                    let _ = tx.blocking_send(CommandEvent::Error(error.to_string()));
                    break;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt as _, path::Path};

    fn create_mode(path: &Path) -> io::Result<u32> {
        Ok(fs::File::create_new(path)?.metadata()?.permissions().mode() & 0o777)
    }

    #[test]
    fn only_the_sidecar_gets_the_private_mask() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let parent_mode = create_mode(&dir.path().join("parent-before"))?;
        let data = dir.path().join("child data; $1");
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#"printf '%s\r\nlast' "$$"; printf 'stderr' >&2; : > "$1"; exit 17"#,
                "test",
            ])
            .arg(&data);
        let (mut events, child) = spawn(command)?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        loop {
            match events.blocking_recv() {
                Some(CommandEvent::Stdout(line)) => stdout.extend(line),
                Some(CommandEvent::Stderr(line)) => stderr.extend(line),
                Some(CommandEvent::Terminated(status)) => {
                    assert_eq!(status.code, Some(17));
                    break;
                }
                _ => anyhow::bail!("missing sidecar log or exit event"),
            }
        }
        assert_eq!(stdout, format!("{}\r\nlast", child.pid()).as_bytes());
        assert_eq!(stderr, b"stderr");
        assert_eq!(data.metadata()?.permissions().mode() & 0o777, 0o600);
        assert_eq!(create_mode(&dir.path().join("parent-after"))?, parent_mode);

        let unavailable = dir.path().join("unavailable");
        assert_eq!(
            spawn(Command::new(&unavailable)).err().map(|error| error.kind()),
            Some(io::ErrorKind::NotFound)
        );
        fs::write(&unavailable, b"not executable")?;
        assert_eq!(
            spawn(Command::new(&unavailable)).err().map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied)
        );
        #[cfg(target_os = "linux")]
        {
            fs::set_permissions(&unavailable, fs::Permissions::from_mode(0o700))?;
            assert_eq!(
                spawn(Command::new(unavailable))
                    .err()
                    .and_then(|error| error.raw_os_error()),
                Some(libc::ENOEXEC)
            );
        }
        assert_eq!(create_mode(&dir.path().join("parent-after-error"))?, parent_mode);
        Ok(())
    }

    #[test]
    fn killing_the_sidecar_reaps_and_reports_the_signal() -> anyhow::Result<()> {
        let mut command = Command::new("/bin/sleep");
        command.arg("60");
        let (mut events, child) = spawn(command)?;
        child.kill()?;
        match events.blocking_recv() {
            Some(CommandEvent::Terminated(status)) => assert_eq!(status.signal, Some(libc::SIGKILL)),
            _ => anyhow::bail!("missing sidecar termination event"),
        }
        Ok(())
    }
}
