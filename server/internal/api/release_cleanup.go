package api

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"

	"github.com/shi-YangYang/VergeN/server/internal/store"
	"github.com/shi-YangYang/VergeN/server/internal/web"
)

var errReleaseRoleChanged = errors.New("release role changed")
var errHistoryConfirmationRequired = errors.New("historical release cleanup requires confirmation")

type packageNames map[string]bool

// Resolve names, never filesystem paths. For legacy links, claiming ownership
// requires our host. Protecting another release is intentionally conservative:
// the same panel (and its /files links) can be reached under multiple hostnames.
func (names packageNames) addURL(raw string, host string, claim bool) {
	u, err := url.Parse(raw)
	if err != nil || u.User != nil || (u.Scheme != "" && u.Scheme != "https" && u.Scheme != "http") || !strings.HasPrefix(u.Path, "/files/") {
		return
	}
	if claim && (u.RawQuery != "" || u.Fragment != "" || (u.Host != "" && !strings.EqualFold(u.Host, host))) {
		return
	}
	name := strings.TrimPrefix(u.Path, "/files/")
	if _, ok := web.PackageFile(name, 0); ok {
		names[name] = true
	}
}

func (names packageNames) addManifest(raw, host string, claim bool) error {
	if raw == "" {
		return nil
	}
	var m updaterManifest
	if err := json.Unmarshal([]byte(raw), &m); err != nil {
		return err
	}
	// signManifestURLs serves both single-target and per-platform artifacts.
	names.addURL(m.URL, host, claim)
	for _, artifact := range m.Platforms {
		names.addURL(artifact.URL, host, claim)
	}
	return nil
}

func (a *Server) collectFiles(releases []*store.Release, id int64, host string) (owned, protected packageNames, err error) {
	owned, protected = packageNames{}, packageNames{}
	for _, v := range releases {
		claim := v.ID == id
		names := protected
		if claim {
			names = owned
		}
		local, err := a.store.ReleaseFiles(v.ID)
		if err != nil {
			return nil, nil, err
		}
		for _, n := range local {
			names[n] = true
		}
		for _, raw := range []string{v.WinURL, v.LinuxURL, v.MacURL, v.AndroidURL} {
			names.addURL(raw, host, claim)
		}
		feed, err := a.store.ReleaseUpdater(v.ID)
		if err != nil {
			return nil, nil, err
		}
		if err := names.addManifest(feed, host, claim); err != nil {
			return nil, nil, err
		}
	}
	feed, err := a.store.UpdaterManifest()
	if err != nil {
		return nil, nil, err
	}
	return owned, protected, protected.addManifest(feed, "", false)
}

func (a *Server) packageReferenced(name string) (bool, error) {
	releases, err := a.store.ListDownloadReleases()
	if err != nil {
		return false, err
	}
	_, protected, err := a.collectFiles(releases, 0, "")
	return protected[name], err
}

// Signatures are normally stored in the manifest. Some older installations
// also kept signed package sidecars on disk.
func packagePayloadName(name string) (string, bool) {
	if strings.EqualFold(filepath.Ext(name), ".sig") {
		name = name[:len(name)-4]
	}
	_, ok := web.PackageFile(name, 0)
	return name, ok
}

var legacyPackageSuffix = regexp.MustCompile(`^(android-(arm64-v8a|armeabi-v7a|x86_64|x86|universal)\.apk|[0-9]+\.(x86_64|aarch64|i386|i686|armhfp)\.rpm)$`)

func versionOwnsName(name, version string) bool {
	if len(name) < 6 || !strings.EqualFold(name[:6], "VergeN") {
		return false
	}
	suffix := name[6:]
	if strings.HasPrefix(suffix, "_"+version+"_") {
		return true
	}
	tail, ok := strings.CutPrefix(suffix, "-"+version+"-")
	return ok && legacyPackageSuffix.MatchString(tail)
}

// removeRelease runs under publicationMu. A rename in the downloads filesystem
// lets us put every file back if staging or the SQLite transaction fails.
func (a *Server) removeRelease(id int64, expected, host string) error {
	releases, err := a.store.ListDownloadReleases()
	if err != nil {
		return err
	}
	var release *store.Release
	for _, v := range releases {
		if v.ID == id {
			release = v
			break
		}
	}
	if release == nil {
		// A previous request may have committed the DB deletion but failed to
		// unlink its private staging directory. Retrying finishes that cleanup.
		if a.downloads != "" {
			found, err := settleReleaseStage(a.downloads, id, false)
			if found || err != nil {
				return err
			}
		}
		return store.ErrNotFound
	}
	current := release.ID == releases[0].ID
	if !current && expected == "" {
		// Pre-cleanup panels explicitly promised to leave the files on disk.
		return errHistoryConfirmationRequired
	}
	if expected != "" && (expected == "current") != current {
		return errReleaseRoleChanged
	}
	if a.downloads != "" {
		if _, err := settleReleaseStage(a.downloads, id, true); err != nil {
			return err
		}
	}
	if !current && a.downloads != "" {
		owned, protected, err := a.collectFiles(releases, id, host)
		if err != nil {
			return err
		}
		version := strings.TrimPrefix(strings.TrimSpace(release.Version), "v")
		matchVersion := validReleaseVersion(version)
		for _, v := range releases {
			if v.ID != id && strings.TrimPrefix(strings.TrimSpace(v.Version), "v") == version {
				matchVersion = false
			}
		}
		entries, err := os.ReadDir(a.downloads)
		if err != nil {
			return err
		}
		var files []string
		for _, e := range entries {
			base, ok := packagePayloadName(e.Name())
			if !ok || protected[base] || (!owned[base] && !(matchVersion && versionOwnsName(base, version))) {
				continue
			}
			info, err := e.Info()
			if errors.Is(err, os.ErrNotExist) {
				continue
			}
			if err != nil {
				return err
			}
			if info.Mode().IsRegular() {
				files = append(files, e.Name())
			}
		}
		if len(files) > 0 {
			stage := releaseStage(a.downloads, id)
			if err := os.Mkdir(stage, 0700); err != nil {
				return err
			}
			for _, name := range files {
				if err := os.Rename(filepath.Join(a.downloads, name), filepath.Join(stage, name)); err != nil && !errors.Is(err, os.ErrNotExist) {
					_, restoreErr := settleReleaseStage(a.downloads, id, true)
					return errors.Join(err, restoreErr)
				}
			}
		}
	}
	found, err := a.store.DeleteRelease(id)
	if !found && err == nil {
		err = store.ErrNotFound
	}
	if a.downloads != "" {
		_, finishErr := settleReleaseStage(a.downloads, id, err != nil)
		err = errors.Join(err, finishErr)
	}
	return err
}

const stagePrefix = ".release-cleanup-"

func releaseStage(dir string, id int64) string {
	return filepath.Join(dir, stagePrefix+strconv.FormatInt(id, 10))
}

// An interrupted deletion can be reconciled from the committed DB state. Only
// process our private, flat directory; never follow links or remove new files.
func settleReleaseStage(dir string, id int64, restore bool) (bool, error) {
	stage := releaseStage(dir, id)
	info, err := os.Lstat(stage)
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	if !info.IsDir() {
		return false, fmt.Errorf("invalid release cleanup directory %q", stage)
	}
	entries, err := os.ReadDir(stage)
	if err != nil {
		return true, err
	}
	for _, e := range entries {
		from := filepath.Join(stage, e.Name())
		info, err := e.Info()
		if err != nil {
			return true, err
		}
		if _, ok := packagePayloadName(e.Name()); !ok || !info.Mode().IsRegular() {
			return true, fmt.Errorf("unexpected cleanup entry %q", from)
		}
		if restore {
			to := filepath.Join(dir, e.Name())
			// Never replace a file placed by another process during downtime.
			if err := os.Link(from, to); err != nil {
				current, statErr := os.Lstat(to)
				if !errors.Is(err, os.ErrExist) || statErr != nil || !os.SameFile(info, current) {
					return true, err
				}
			}
		}
		if err := os.Remove(from); err != nil {
			return true, err
		}
	}
	return true, os.Remove(stage)
}

// Stage names are private to this store and never accepted by the upload API.
func recoverReleaseStages(s *store.Store, dir string) error {
	if dir == "" {
		return nil
	}
	entries, err := os.ReadDir(dir)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	var failures []error
	for _, e := range entries {
		suffix, ok := strings.CutPrefix(e.Name(), stagePrefix)
		if !ok || !e.IsDir() {
			continue
		}
		id, err := strconv.ParseInt(suffix, 10, 64)
		if err != nil || id < 1 || suffix != strconv.FormatInt(id, 10) {
			continue
		}
		_, err = s.GetReleaseByID(id)
		if err == nil || errors.Is(err, store.ErrNotFound) {
			_, err = settleReleaseStage(dir, id, err == nil)
		}
		if err != nil {
			failures = append(failures, err)
		}
	}
	return errors.Join(failures...)
}
