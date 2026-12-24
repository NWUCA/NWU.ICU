// Command httpbench measures the local synthetic fixture described in README.
// The only allowed destination is a loopback port published by the test stack.
package main

import (
	"bytes"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"log"
	"math"
	"net/http"
	"net/http/cookiejar"
	"os"
	"slices"
	"sync"
	"time"
)

type scenario struct {
	Name, Path, Body string
}

var scenarios = []scenario{
	{"csrf", "/api/user/csrf/", ""},
	{"schools", "/api/assessment/school/", ""},
	{"browse100", "/api/resources/browse/?path=/", ""},
	{"guestbook", "/api/guestbook/", ""},
	{"pinyin10k", "/api/search/", `{"type":"teacher","keyword":"chongqingyinhang","current_page":1,"page_size":10}`},
}

// Mirror the gateway on loopback. Keep HTTPS origins in the cookie jar and
// use plain HTTP only on the local hop between the load generator and app.
type gateway struct{ transport http.Transport }

func (g *gateway) RoundTrip(req *http.Request) (*http.Response, error) {
	r := req.Clone(req.Context())
	r.URL.Scheme = "http"
	r.Header.Set("X-Forwarded-Proto", "https")
	return g.transport.RoundTrip(r)
}

type client struct {
	h             *http.Client
	origin, token string
}

func (c *client) request(s scenario) error {
	method := "GET"
	if s.Body != "" {
		method = "POST"
	}
	req, err := http.NewRequest(method, c.origin+s.Path, bytes.NewBufferString(s.Body))
	if err != nil {
		return err
	}
	req.Header.Set("Accept", "application/json")
	if method == "POST" {
		req.Header.Set("Origin", c.origin)
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("X-CSRFToken", c.token)
	}
	res, err := c.h.Do(req)
	if err != nil {
		return err
	}
	defer res.Body.Close()
	raw, err := io.ReadAll(io.LimitReader(res.Body, 2<<20))
	if err != nil {
		return err
	}
	if res.StatusCode != 200 {
		return fmt.Errorf("%s: HTTP %d", s.Name, res.StatusCode)
	}
	var body struct {
		Errors   []json.RawMessage
		Contents struct {
			CSRF    string             `json:"csrf_token"`
			Total   int                `json:"total_count"`
			Results []struct{ ID int } `json:"search_result"`
			Entries []json.RawMessage
			Schools []json.RawMessage
			Count   int
		}
	}
	if err = json.Unmarshal(raw, &body); err != nil {
		return err
	}
	if len(body.Errors) > 0 {
		return fmt.Errorf("%s: error response", s.Name)
	}
	switch s.Name {
	case "csrf":
		if body.Contents.CSRF == "" {
			return fmt.Errorf("missing csrf")
		}
		c.token = body.Contents.CSRF
	case "schools":
		if len(body.Contents.Schools) != 40 {
			return fmt.Errorf("expected 40 schools, got %d", len(body.Contents.Schools))
		}
	case "guestbook":
		if body.Contents.Count != 1000 {
			return fmt.Errorf("expected 1000 guestbook entries, got %d", body.Contents.Count)
		}
	case "browse100":
		if len(body.Contents.Entries) != 100 {
			return fmt.Errorf("unexpected fixture size %d", len(body.Contents.Entries))
		}
	case "pinyin10k":
		if body.Contents.Total != 20 || len(body.Contents.Results) != 10 {
			return fmt.Errorf("expected 20 hits, got %d", body.Contents.Total)
		}
		for i, r := range body.Contents.Results {
			if r.ID != 500*(i+1) {
				return fmt.Errorf("unexpected result id %d at %d", r.ID, i)
			}
		}
	}
	return nil
}

type result struct {
	Scenario                               string
	Round, Concurrency, Requests, Failures int
	RPS, P50ms, P95ms, P99ms               float64
	SamplesMicros                          []int64
}

func measure(clients []*client, s scenario, round, requests int) result {
	latencies := make([]int64, requests)
	var wg sync.WaitGroup
	start := time.Now()
	for i, c := range clients {
		wg.Go(func() {
			for j := i; j < requests; j += len(clients) {
				before := time.Now()
				if err := c.request(s); err != nil {
					latencies[j] = -1
					continue
				}
				latencies[j] = time.Since(before).Microseconds()
			}
		})
	}
	wg.Wait()
	elapsed := time.Since(start)
	sorted := slices.Clone(latencies)
	slices.Sort(sorted)
	failed := 0
	for failed < len(sorted) && sorted[failed] < 0 {
		failed++
	}
	sorted = sorted[failed:]
	pct := func(q float64) float64 {
		if len(sorted) == 0 {
			return 0
		}
		return float64(sorted[int(math.Ceil(q*float64(len(sorted))))-1]) / 1000
	}
	return result{s.Name, round, len(clients), requests, failed, float64(len(sorted)) / elapsed.Seconds(), pct(.50), pct(.95), pct(.99), latencies}
}
func main() {
	port := flag.Int("port", 0, "port of an isolated local fixture")
	requests := flag.Int("n", 120, "requests per scenario per round")
	concurrent := flag.Int("c", 4, "number of clients, each with a private cookie jar")
	rounds := flag.Int("rounds", 3, "measurement rounds")
	flag.Parse()
	if *port < 1 || *port > 65535 || *concurrent < 1 || *concurrent > 32 || *requests < *concurrent || *rounds < 1 {
		log.Fatal("invalid arguments")
	}
	clients := make([]*client, *concurrent)
	for i := range clients {
		jar, _ := cookiejar.New(nil)
		clients[i] = &client{&http.Client{Transport: &gateway{http.Transport{DisableKeepAlives: true}}, Timeout: 20 * time.Second, Jar: jar, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}, fmt.Sprintf("https://127.0.0.1:%d", *port), ""}
		for _, s := range scenarios {
			if err := clients[i].request(s); err != nil {
				log.Fatalf("warmup: %v", err)
			}
		}
	}
	enc := json.NewEncoder(os.Stdout)
	failures := 0
	for round := 1; round <= *rounds; round++ {
		for _, s := range scenarios {
			got := measure(clients, s, round, *requests)
			failures += got.Failures
			if err := enc.Encode(got); err != nil {
				log.Fatal(err)
			}
		}
	}
	if failures > 0 {
		log.Fatalf("%d failed requests", failures)
	}
}
