package config

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	U "net/url"
	"os"
	P "path"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"time"

	"cfa/native/app"

	"github.com/metacubex/mihomo/adapter/provider"
	clashHttp "github.com/metacubex/mihomo/component/http"
	RB "github.com/metacubex/mihomo/rules/bundle"
)

type Status struct {
	Action            string   `json:"action"`
	Args              []string `json:"args"`
	Progress          int      `json:"progress"`
	MaxProgress       int      `json:"max"`
	SubUpload         *int64   `json:"subUpload,omitempty"`
	SubDownload       *int64   `json:"subDownload,omitempty"`
	SubTotal          *int64   `json:"subTotal,omitempty"`
	SubExpire         *int64   `json:"subExpire,omitempty"`
	SubUpdateInterval *int64   `json:"subUpdateInterval,omitempty"`
}

type fetchHeader struct {
	SubscriptionUserInfo  string
	ProfileUpdateInterval string
}

func openUrl(ctx context.Context, url string) (io.ReadCloser, fetchHeader, error) {
	response, err := clashHttp.HttpRequest(ctx, url, http.MethodGet, http.Header{"User-Agent": {"ClashMetaForAndroid/" + app.VersionName()}}, nil)

	if err != nil {
		return nil, fetchHeader{}, err
	}
	if response.StatusCode/100 != 2 {
		response.Body.Close()
		return nil, fetchHeader{}, fmt.Errorf("subscription fetch returned HTTP %d", response.StatusCode)
	}

	return response.Body, fetchHeader{
		SubscriptionUserInfo:  response.Header.Get("subscription-userinfo"),
		ProfileUpdateInterval: response.Header.Get("profile-update-interval"),
	}, nil
}

func openContent(url string) (io.ReadCloser, error) {
	return app.OpenContent(url)
}

func fetch(url *U.URL, file string) (fetchHeader, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()

	var reader io.ReadCloser
	var header fetchHeader
	var err error

	switch url.Scheme {
	case "http", "https":
		reader, header, err = openUrl(ctx, url.String())
	case "content":
		reader, err = openContent(url.String())
	default:
		err = fmt.Errorf("unsupported scheme %s of %s", url.Scheme, url)
	}

	if err != nil {
		return fetchHeader{}, err
	}

	defer reader.Close()

	return header, writeFile(file, reader)
}

func writeFile(file string, reader io.Reader) error {
	_ = os.MkdirAll(P.Dir(file), 0700)

	f, err := os.OpenFile(file, os.O_WRONLY|os.O_TRUNC|os.O_CREATE, 0600)
	if err != nil {
		return err
	}

	_, err = io.Copy(f, reader)
	if closeErr := f.Close(); err == nil {
		err = closeErr
	}
	if err != nil {
		_ = os.Remove(file)
	}

	return err
}

func parseProfileUpdateInterval(value string) (int64, bool) {
	hours, err := strconv.ParseInt(strings.TrimSpace(value), 10, 64)
	if err != nil {
		return 0, false
	}

	if hours <= 0 {
		return 0, true
	}

	interval := time.Duration(hours) * time.Hour
	if interval < 15*time.Minute {
		interval = 15 * time.Minute
	}

	return int64(interval / time.Millisecond), true
}

func reportSubscriptionInfo(header fetchHeader, reportStatus func(string)) {
	userinfo := header.SubscriptionUserInfo
	updateIntervalHeader := header.ProfileUpdateInterval
	if userinfo == "" && updateIntervalHeader == "" {
		return
	}

	status := Status{
		Action:      "SubscriptionInfo",
		Args:        []string{},
		Progress:    -1,
		MaxProgress: -1,
	}

	if userinfo != "" {
		info := provider.NewSubscriptionInfo(userinfo)
		expire := info.Expire * 1000
		status.SubUpload = &info.Upload
		status.SubDownload = &info.Download
		status.SubTotal = &info.Total
		status.SubExpire = &expire
	}

	if interval, ok := parseProfileUpdateInterval(updateIntervalHeader); ok {
		status.SubUpdateInterval = &interval
	}

	bytes, _ := json.Marshal(&status)
	reportStatus(string(bytes))
}

func FetchAndValid(
	path string,
	url string,
	force bool,
	reportStatus func(string),
) error {
	return fetchAndValid(path, url, force, false, reportStatus)
}

// This entry point runs in the app process, not the process hosting the live tunnel.
// Mihomo's parser and age support both use process-global state.
var managedCheckLock sync.Mutex

func PrepareManaged(path, url, key string) error {
	managedCheckLock.Lock()
	defer managedCheckLock.Unlock()
	if key != "" {
		SetGlobalSecretKeys(key)
	} else {
		SetGlobalSecretKeys()
	}
	defer SetGlobalSecretKeys()
	return fetchAndValid(path, url, url != "", true, func(string) {})
}

func fetchAndValid(path, url string, force, managed bool, reportStatus func(string)) error {
	configPath := P.Join(path, "config.yaml")

	if _, err := os.Stat(configPath); force || (!managed && os.IsNotExist(err)) {
		url, err := U.Parse(url)
		if err != nil {
			return err
		}

		bytes, _ := json.Marshal(&Status{
			Action:      "FetchConfiguration",
			Args:        []string{url.Host},
			Progress:    -1,
			MaxProgress: -1,
		})

		reportStatus(string(bytes))

		header, err := fetch(url, configPath)
		if err != nil {
			return err
		}

		reportSubscriptionInfo(header, reportStatus)
	}

	defer runtime.GC()

	// A broken global override must not make a healthy company file look damaged.
	rawCfg, err := unmarshalAndPatch(path, !managed)
	if err != nil {
		return err
	}

	var providerErr error
	forEachProviders(rawCfg, func(index int, total int, name string, provider map[string]any, prefix string) {
		if managed && !force {
			// Remote provider caches are optional at rest. Local-only providers aren't.
			if provider["type"] == "file" {
				path, _ := provider["path"].(string)
				if info, err := os.Stat(path); err != nil || !info.Mode().IsRegular() || info.Size() == 0 {
					providerErr = fmt.Errorf("missing file for provider %s", name)
				}
			}
			return
		}
		bytes, _ := json.Marshal(&Status{
			Action:      "FetchProviders",
			Args:        []string{name},
			Progress:    index,
			MaxProgress: total,
		})

		reportStatus(string(bytes))

		us, uok := provider["url"].(string)
		ps, pok := provider["path"].(string)

		if !pok {
			if managed && provider["type"] == "file" {
				providerErr = fmt.Errorf("missing path for provider %s", name)
			}
			return
		}

		if info, err := os.Stat(ps); err == nil && (!managed || (info.Mode().IsRegular() && info.Size() > 0)) {
			return
		}
		if !uok || us == "" {
			if managed && provider["type"] == "file" {
				providerErr = fmt.Errorf("missing file for provider %s", name)
			}
			return
		}

		url, err := U.Parse(us)
		if err != nil {
			if managed {
				providerErr = err
			}
			return
		}

		if prefix == RULES {
			if pib, uok := provider["path-in-bundle"]; uok {
				if pib, uok := pib.(string); uok && pib != "" {
					// actually, we don't need to extract the file here; the core will do it.
					// however, due to historical reasons, CMFA fetches provider content when loading profile,
					// so we maintain consistency with the old behavior.
					if file, err := RB.Open(pib); err == nil {
						defer file.Close()
						if err := writeFile(ps, file); err == nil {
							return
						}
					}
				}
			}
		}

		if _, err = fetch(url, ps); managed {
			if err != nil {
				providerErr = err
			} else if info, err := os.Stat(ps); err != nil || !info.Mode().IsRegular() || info.Size() == 0 {
				providerErr = fmt.Errorf("empty file for provider %s", name)
			}
		}
	})
	if providerErr != nil {
		return providerErr
	}

	bytes, _ := json.Marshal(&Status{
		Action:      "Verifying",
		Args:        []string{},
		Progress:    0xffff,
		MaxProgress: 0xffff,
	})

	reportStatus(string(bytes))

	cfg, err := Parse(rawCfg)
	if err != nil {
		return err
	}

	destroyProviders(cfg)

	return nil
}
