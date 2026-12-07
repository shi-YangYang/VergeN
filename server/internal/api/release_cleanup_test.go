package api

import (
	"database/sql"
	"errors"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/shi-YangYang/VergeN/server/internal/auth"
	"github.com/shi-YangYang/VergeN/server/internal/store"
)

func TestDeleteHistoricalReleaseFiles(t *testing.T) {
	dir := t.TempDir()
	dbPath := filepath.Join(t.TempDir(), "releases.db")
	s, err := store.Open(dbPath)
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	a, err := NewServer(s, dir)
	if err != nil {
		t.Fatal(err)
	}
	h, err := a.Handler()
	if err != nil {
		t.Fatal(err)
	}
	hash, err := auth.HashPassword("fixture")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := s.CreateUser("owner", hash, "admin", time.Now()); err != nil {
		t.Fatal(err)
	}
	_, session := login(t, h, "owner", "fixture")
	token := session["access_token"].(string)
	const base = "https://ops.example.com"
	const api = base + "/api/v1/admin/releases/"
	create := func(r store.Release) *store.Release {
		t.Helper()
		v, e := s.CreateRelease(&r, time.Now())
		if e != nil {
			t.Fatal(e)
		}
		return v
	}
	old := create(store.Release{Version: "1.2.3", WinURL: base + "/files/%E6%97%A7.exe", LinuxURL: "https://cdn.example.com/files/external.deb", MacURL: base + "/files/missing.dmg"})
	latest := create(store.Release{Version: "1.2.30", WinURL: base + "/files/VergeN_1.2.3_shared.exe", AndroidURL: base + "/files/latest.apk"})
	oldFeed := `{"version":"1.2.3","url":"/files/selected-root.exe","platforms":{"darwin-aarch64":{"url":"https://ops.example.com/files/selected.app.tar.gz"}}}`
	if err := s.SetSetting("release_updater_"+strconv.FormatInt(old.ID, 10), oldFeed); err != nil {
		t.Fatal(err)
	}
	savedFeed := `{"url":"/files/VergeN_1.2.3_saved-root.exe","signature":"saved"}`
	if err := s.SetSetting("release_updater_"+strconv.FormatInt(latest.ID, 10), savedFeed); err != nil {
		t.Fatal(err)
	}
	feed := `{"url":"/files/VergeN_1.2.3_active-root.exe","signature":"active","platforms":{"darwin-aarch64":{"url":"https://ops.example.com/files/VergeN_1.2.3_used.app.tar.gz"}}}`
	if err := s.SetUpdaterManifest(feed); err != nil {
		t.Fatal(err)
	}
	gone := []string{"旧.exe", "selected-root.exe", "selected-root.exe.sig", "旧.exe.sig", "selected.app.tar.gz", "selected.app.tar.gz.sig", "VergeN_1.2.3_安卓.apk", "vergen-1.2.3-android-arm64-v8a.apk", "VergeN_1.2.3_Linux.deb.sig", "VergeN-1.2.3-1.x86_64.rpm"}
	kept := []string{"VergeN_1.2.3_saved-root.exe", "VergeN_1.2.3_saved-root.exe.sig", "VergeN_1.2.3_active-root.exe", "VergeN_1.2.3_active-root.exe.sig", "external.deb", "random.apk", "VergeN_1.2.30_x64.exe", "VergeN_1.2.3-beta.1_x64.exe", "vergen-1.2.3-android-beta-android-arm64-v8a.apk", "VergeN_1.2.3_notes.txt", "VergeN_1.2.3_shared.exe", "VergeN_1.2.3_shared.exe.sig", "VergeN_1.2.3_used.app.tar.gz", "VergeN_1.2.3_used.app.tar.gz.sig", "latest.apk"}
	for _, n := range append(append([]string{}, gone...), kept...) {
		if err := os.WriteFile(filepath.Join(dir, n), []byte(n), 0600); err != nil {
			t.Fatal(err)
		}
	}
	check := func(names []string, exist bool) {
		t.Helper()
		for _, name := range names {
			content, e := os.ReadFile(filepath.Join(dir, name))
			if exist && (e != nil || string(content) != name) || !exist && !errors.Is(e, os.ErrNotExist) {
				t.Errorf("%s: expect exists=%t, err=%v", name, exist, e)
			}
		}
	}
	del := func(id int64, query string, want int) {
		t.Helper()
		if c, b := doJSON(t, h, "DELETE", api+strconv.FormatInt(id, 10)+query, token, nil); c != want {
			t.Fatalf("DELETE %d%s = %d (%v), want %d", id, query, c, b, want)
		}
	}
	for _, name := range []string{"VergeN_1.2.3_active-root.exe", "VergeN_1.2.3_saved-root.exe"} {
		if c, _ := doJSON(t, h, "DELETE", base+"/api/v1/admin/packages/"+name, token, nil); c != http.StatusConflict {
			t.Errorf("manual delete of root updater %s = %d; want conflict", name, c)
		}
	}
	// Older panels promise to keep files and omit the role at confirmation.
	code, body := doJSON(t, h, "DELETE", api+strconv.FormatInt(old.ID, 10), token, nil)
	if code != http.StatusConflict {
		t.Fatalf("unconfirmed history deletion = %d, want 409", code)
	}
	reason, _ := body["error"].(map[string]any)
	message, _ := reason["message"].(string)
	if !strings.Contains(message, "刷新") {
		t.Fatalf("old panel cannot prompt for a refresh: %v", body)
	}
	if _, err := s.GetReleaseByID(old.ID); err != nil {
		t.Fatal(err)
	}
	check(gone, true)
	del(old.ID, "?expected=future", http.StatusBadRequest)
	del(old.ID, "?expected=current", http.StatusConflict)
	del(latest.ID, "?expected=history", http.StatusConflict)
	check(gone, true)
	probe, err := sql.Open("sqlite", dbPath)
	if err != nil {
		t.Fatal(err)
	}
	defer probe.Close()
	if _, err := probe.Exec("CREATE TRIGGER deny_release_delete BEFORE DELETE ON releases BEGIN SELECT RAISE(FAIL, 'fixture denies deletion'); END"); err != nil {
		t.Fatal(err)
	}
	del(old.ID, "?expected=history", http.StatusInternalServerError)
	check(gone, true)
	if _, err := probe.Exec("DROP TRIGGER deny_release_delete"); err != nil {
		t.Fatal(err)
	}
	// An unavailable download volume must not remove this history row. Restore
	// the volume then retry without having to re-publish or re-select files.
	if err := os.Rename(dir, dir+"-offline"); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if _, err := os.Stat(dir); errors.Is(err, os.ErrNotExist) {
			os.Rename(dir+"-offline", dir)
		}
	})
	del(old.ID, "?expected=history", http.StatusInternalServerError)
	if _, err := s.GetReleaseByID(old.ID); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(dir+"-offline", dir); err != nil {
		t.Fatal(err)
	}
	// Simulate interruption after a move, before committing SQLite: startup
	// must restore the published file before the admin retries.
	stage := releaseStage(dir, old.ID)
	if err := os.Mkdir(stage, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(filepath.Join(dir, gone[0]), filepath.Join(stage, gone[0])); err != nil {
		t.Fatal(err)
	}
	if _, err := NewServer(s, dir); err != nil {
		t.Fatal(err)
	}
	check(gone, true)
	del(old.ID, "?expected=history", http.StatusNoContent)
	check(gone, false)
	check(kept, true)
	if _, err := s.GetReleaseByID(old.ID); !errors.Is(err, store.ErrNotFound) {
		t.Fatalf("release remains: %v", err)
	}
	del(old.ID, "?expected=history", http.StatusNotFound)
	del(latest.ID, "", http.StatusNoContent) // Old panels can still withdraw the current release.
	check(kept, true)

	// An explicit package selection remains ours when the panel changes hosts.
	// When two selected history rows use the same file, only the last deletion
	// may remove it (the batch UI uses these same individual DELETE requests).
	const app = "portable.exe"
	for _, name := range []string{app, "new.apk"} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(name), 0600); err != nil {
			t.Fatal(err)
		}
	}
	publish := func(version, platform, name string) int64 {
		t.Helper()
		code, b := doJSON(t, h, "POST", api[:len(api)-1], token, map[string]any{
			"version": version, "base_url": "https://old-ops.example.com", "packages": map[string]string{platform: name},
		})
		if code != 201 {
			t.Fatalf("publish: %d %v", code, b)
		}
		return int64(b["release"].(map[string]any)["id"].(float64))
	}
	first := publish("2.0.0", "windows", app)
	second := publish("2.0.1", "windows", app)
	publish("2.0.2", "android", "new.apk")
	del(first, "?expected=history", http.StatusNoContent)
	check([]string{app}, true)
	del(second, "?expected=history", http.StatusNoContent)
	check([]string{app}, false)
	check([]string{"new.apk"}, true)

}
