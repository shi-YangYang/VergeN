package api

import (
	"encoding/json"
	"fmt"
	"io"
	"mime"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/shi-YangYang/VergeN/server/internal/auth"
	"github.com/shi-YangYang/VergeN/server/internal/store"
)

func TestDownloadDingtalkAccess(t *testing.T) {
	_, s := newTestBackend(t)
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "app.apk"), []byte("installer"), 0600); err != nil {
		t.Fatal(err)
	}
	a, err := NewServer(s, dir)
	if err != nil {
		t.Fatal(err)
	}
	h, err := a.Handler()
	if err != nil {
		t.Fatal(err)
	}
	get := func(path string, cookies ...*http.Cookie) *httptest.ResponseRecorder {
		t.Helper()
		r := httptest.NewRequest("GET", "https://ops.example.com"+path, nil)
		for _, c := range cookies {
			r.AddCookie(c)
		}
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, r)
		return rec
	}
	const listing = "/api/v1/download/releases"
	if get("/download").Code != http.StatusOK || get(listing).Code != http.StatusOK || get("/api/v1/public/releases").Code != 404 {
		t.Fatal("unexpected anonymous download access")
	}
	set := func(key, value string) {
		t.Helper()
		if err := s.SetSetting(key, value); err != nil {
			t.Fatal(err)
		}
	}
	set(settingDingtalkKey, "key")
	set(settingDingtalkSecret, "secret")
	if get("/download/login").Header().Get("Location") != "/download?login_error=config" {
		t.Fatal("missing CorpId allowed")
	}
	set(settingDingtalkCorp, "company")

	tokenCorp := "other"
	original := http.DefaultTransport
	t.Cleanup(func() { http.DefaultTransport = original })
	http.DefaultTransport = dingtalkTestTransport(func(r *http.Request) (*http.Response, error) {
		body := `{"unionId":"employee-union","nick":"employee"}`
		if r.URL.Path == "/v1.0/oauth2/userAccessToken" {
			body = `{"accessToken":"employee-token","corpId":"` + tokenCorp + `"}`
		}
		return &http.Response{StatusCode: 200, Body: io.NopCloser(strings.NewReader(body)), Header: make(http.Header)}, nil
	})
	beginLogin := func(start string) (string, []*http.Cookie) {
		t.Helper()
		begin := get(start)
		location, err := url.Parse(begin.Header().Get("Location"))
		if err != nil || location.Host != "login.dingtalk.com" || location.Query().Get("scope") != "openid corpid" || location.Query().Get("redirect_uri") != "https://ops.example.com"+dingtalkCallbackPath {
			t.Fatal("invalid web authorization redirect")
		}
		path := dingtalkCallbackPath + "?authCode=code&state=" + url.QueryEscape(location.Query().Get("state"))
		if get(path).Header().Get("Location") != "/download?login_error=expired" {
			t.Fatal("accepted callback from another browser")
		}
		return path, begin.Result().Cookies()
	}
	callback := func() *httptest.ResponseRecorder {
		path, cookies := beginLogin("/download/login")
		return get(path, cookies...)
	}
	if callback().Header().Get("Location") != "/download?login_error=corp" {
		t.Fatal("accepted non-company login")
	}
	tokenCorp = "company"
	result := callback()
	if result.Header().Get("Location") != "/download" {
		t.Fatal("failed to return employee to downloads")
	}
	var session *http.Cookie
	for _, c := range result.Result().Cookies() {
		if c.MaxAge > 0 {
			session = c
		}
	}
	if session == nil || session.MaxAge != 30*86400 || !session.HttpOnly || !session.Secure || session.SameSite != http.SameSiteLaxMode {
		t.Fatal("missing protected session cookie")
	}
	if get("/download", session).Code != 200 || get(listing, session).Code != 200 || get("/files/app.apk", session).Body.String() != "installer" {
		t.Fatal("employee could not use downloads")
	}
	if code, _ := doJSON(t, h, "GET", "/api/v1/client/bootstrap", session.Value, nil); code != 401 {
		t.Fatal("download cookie accepted as a client token")
	}
	const name = "VergeN 安卓+测试 0.1.6.apk"
	filePath := "/files/" + url.PathEscape(name)
	if err := os.WriteFile(filepath.Join(dir, name), []byte("selected installer"), 0600); err != nil {
		t.Fatal(err)
	}
	attachment := get(filePath)
	kind, params, err := mime.ParseMediaType(attachment.Header().Get("Content-Disposition"))
	if err != nil || attachment.Code != http.StatusOK || attachment.Body.String() != "selected installer" || kind != "attachment" || params["filename"] != name {
		t.Fatal("the anonymous browser did not receive the requested installer")
	}
	for _, method := range []string{http.MethodHead, http.MethodGet} {
		req := httptest.NewRequest(method, filePath, nil)
		if method == http.MethodGet {
			req.Header.Set("Range", "bytes=1-3")
		}
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, req)
		if method == http.MethodHead && (rec.Code != 200 || rec.Header().Get("Content-Length") != "18" || rec.Body.Len() != 0) ||
			method == http.MethodGet && (rec.Code != 206 || rec.Body.String() != "ele") {
			t.Fatalf("anonymous %s: %d %q", method, rec.Code, rec.Body.String())
		}
	}
	for start, dest := range map[string]string{
		"/download/login?file=" + url.QueryEscape(name):               filePath,
		"/download/login?target=%2Fdownload%2Freleases%2F1%2Fwindows": "/download/releases/1/windows",
	} {
		if got := get(start); got.Code != http.StatusSeeOther || got.Header().Get("Location") != dest || len(got.Result().Cookies()) != 0 {
			t.Fatalf("legacy installer entry %s prompted for authorization", start)
		}
	}
	// In-flight grants created before installers became public are still bound
	// to the original, validated local action.
	legacyState := downloadTargetStatePrefix + "inflight"
	legacyCookie := a.downloadState(httptest.NewRequest("GET", "https://ops.example.com/download", nil), legacyState)
	legacyCookie.Value = legacyState + "|" + url.QueryEscape(name)
	if got := get(dingtalkCallbackPath+"?authCode=code&state="+legacyState, legacyCookie).Header().Get("Location"); got != filePath {
		t.Fatalf("legacy callback returned to %q", got)
	}
	if get(iosDownloadPath).Code != http.StatusOK {
		t.Fatal("iOS installation instructions must open without login")
	}
	start := "/download/login?target=" + url.QueryEscape(iosDownloadPath)
	loginPath, cookies := beginLogin(start)
	retry, err := url.Parse(get(loginPath+"&error=access_denied", cookies...).Header().Get("Location"))
	if err != nil || retry.Path != "/download" || retry.Query().Get("target") != iosDownloadPath || retry.Query().Get("login_error") != "canceled" {
		t.Fatalf("lost iOS action after cancellation: %v", retry)
	}
	retryQuery := retry.Query()
	retryQuery.Del("login_error")
	loginPath, cookies = beginLogin("/download/login?" + retryQuery.Encode())
	if got := get(loginPath, cookies...).Header().Get("Location"); got != iosDownloadPath {
		t.Fatalf("login returned to %q instead of iOS dialog", got)
	}
	if got := get(start, session).Header().Get("Location"); got != iosDownloadPath {
		t.Fatal("existing employee session triggered another login")
	}
	for _, invalid := range []string{"//other.example/x", "/download/ios?next=//other", "/download/releases/1/other", "/admin"} {
		if got := get("/download/login?target="+url.QueryEscape(invalid), session).Header().Get("Location"); got != "/download" {
			t.Fatalf("unexpected destination for %q: %s", invalid, got)
		}
	}
	u, err := s.GetUserByDingtalkID("employee-union")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := s.SetUserStatus(u.ID, "disabled", time.Now()); err != nil {
		t.Fatal(err)
	}
	if get(listing, session).Code != http.StatusOK || get(iosDownloadPath, session).Code != http.StatusOK || get("/files/app.apk", session).Body.String() != "installer" || callback().Header().Get("Location") != "/download?login_error=disabled" {
		t.Fatal("disabled session changed public access or authorized a new session")
	}
}

func TestPublicCatalogProtectsReleaseLinks(t *testing.T) {
	h, s := newTestBackend(t)
	employee := withEmployeeDownloadSession(t, h, s)
	const external = "https://cdn.example.org/setup.exe?credential=private"
	history, err := s.CreateRelease(&store.Release{Version: "0.1.0", WinURL: external, MacURL: "/files/VergeN.dmg"}, time.Now())
	if err != nil {
		t.Fatal(err)
	}
	if _, err := s.CreateRelease(&store.Release{Version: "0.2.0", WinURL: "https://cdn.example.org/latest.exe"}, time.Now()); err != nil {
		t.Fatal(err)
	}
	serve := func(handler http.Handler, path string) *httptest.ResponseRecorder {
		t.Helper()
		rec := httptest.NewRecorder()
		handler.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, path, nil))
		return rec
	}
	rec := serve(h, "/api/v1/download/releases")
	var catalog struct{ Releases []catalogRelease }
	if rec.Code != 200 || json.Unmarshal(rec.Body.Bytes(), &catalog) != nil || len(catalog.Releases) != 2 || strings.Contains(rec.Body.String(), "cdn.example") || strings.Contains(rec.Body.String(), "updater_platforms") {
		t.Fatal("anonymous catalog omitted versions or exposed private link information")
	}
	newer, older := catalog.Releases[0], catalog.Releases[1]
	want := fmt.Sprintf("/download/releases/%d/windows", history.ID)
	if older.WinURL != "" || older.MacURL != "/files/VergeN.dmg" || older.AndroidURL != "" {
		t.Fatalf("unexpected catalog links: %+v", older)
	}
	if res := serve(h, want); res.Code != http.StatusNotFound || res.Header().Get("Location") != "" {
		t.Fatal("anonymous visitor reached the external URL")
	}
	if res := serve(h, newer.WinURL); res.Code != http.StatusSeeOther || res.Header().Get("Location") != "https://cdn.example.org/latest.exe" {
		t.Fatal("public installer did not redirect directly to the published file")
	}
	if got := serve(employee, want).Header().Get("Location"); got != external {
		t.Fatalf("expected original version-specific download, got %q", got)
	}
	if _, err := s.DeleteRelease(history.ID); err != nil {
		t.Fatal(err)
	}
	if got := serve(employee, want).Code; got != http.StatusNotFound {
		t.Fatalf("deleted external release: %d", got)
	}
}

func TestClientDownloadTicket(t *testing.T) {
	_, s := newTestBackend(t)
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "app.deb"), []byte("file"), 0600); err != nil {
		t.Fatal(err)
	}
	a, err := NewServer(s, dir)
	if err != nil {
		t.Fatal(err)
	}
	h, err := a.Handler()
	if err != nil {
		t.Fatal(err)
	}
	admin := adminLoginToken(t, h, s)
	code, resp := doJSON(t, h, "GET", "https://ops.example.com/api/v1/admin/packages/app.deb/download", admin, nil)
	link, err := url.Parse(resp["url"].(string))
	if code != 200 || err != nil || link.Query().Get("ticket") == "" {
		t.Fatal("missing file ticket")
	}
	serve := func(path string) *httptest.ResponseRecorder {
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, httptest.NewRequest("GET", path, nil))
		return rec
	}
	if err := os.WriteFile(filepath.Join(dir, "mac.app.tar.gz"), []byte("archive"), 0600); err != nil {
		t.Fatal(err)
	}
	if got := serve("/files/mac.app.tar.gz"); got.Code == http.StatusOK || got.Header().Get("Location") != "" {
		t.Fatal("updater-only archive was made public or redirected to login")
	}
	code, archive := doJSON(t, h, "GET", "https://ops.example.com/api/v1/admin/packages/mac.app.tar.gz/download", admin, nil)
	if code != 200 || serve(archive["url"].(string)).Body.String() != "archive" {
		t.Fatal("ticketed archive did not download")
	}
	ticket := link.Query().Get("ticket")
	if serve(link.RequestURI()).Body.String() != "file" || serve("/files/other.deb?ticket="+ticket).Code != 401 {
		t.Fatal("ticket was not restricted to its package")
	}
	if code, _ := doJSON(t, h, "GET", "/api/v1/admin/settings", ticket, nil); code != 401 {
		t.Fatal("file ticket accepted as an admin token")
	}
	id, _, err := auth.ParseAccessToken(a.secret, admin)
	if err != nil {
		t.Fatal(err)
	}
	expired, err := auth.IssueAccessToken(a.downloadSigningKey(), id, "file:app.deb", -time.Minute)
	if err != nil || serve("/files/app.deb?ticket="+expired).Code != 401 {
		t.Fatal("expired file ticket accepted")
	}
}
