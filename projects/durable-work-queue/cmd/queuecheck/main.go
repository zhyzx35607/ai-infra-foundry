package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"math/rand"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sort"
	"strconv"
	"strings"
	"time"
)

type item struct {
	ID         string          `json:"id"`
	Key        string          `json:"key"`
	Payload    json.RawMessage `json:"payload"`
	Attempts   uint32          `json:"attempts"`
	Generation uint64          `json:"generation"`
	LeaseUntil time.Time       `json:"lease_until"`
}

type enqueueResponse struct {
	Item         item `json:"item"`
	Deduplicated bool `json:"deduplicated"`
}

type leaseToken struct {
	ID         string
	Worker     string
	Generation uint64
}

type acceptedRequest struct {
	Key     string
	Payload json.RawMessage
	Item    item
}

type checker struct {
	client     *http.Client
	baseURL    string
	worker     string
	accepted   map[string]acceptedRequest
	byID       map[string]string
	acked      map[string]bool
	leased     map[string]leaseToken
	server     *exec.Cmd
	serverLog  string
	journal    string
	serverPath string
	port       int
}

func main() {
	seed := flag.Int64("seed", 731, "deterministic workload seed")
	operations := flag.Int("operations", 2000, "number of workload operations")
	crashes := flag.Int("crashes", 20, "number of forced crash boundaries")
	flag.Parse()

	if *operations < 1 || *crashes < 0 || *crashes > *operations {
		fatalf("operations must be positive and crashes must be between zero and operations")
	}
	if err := run(*seed, *operations, *crashes); err != nil {
		fatalf("%v", err)
	}
	fmt.Printf("queuecheck passed seed=%d operations=%d crashes=%d accepted=%d acknowledged=%d\n", *seed, *operations, *crashes, lastAccepted, lastAcknowledged)
}

var lastAccepted int
var lastAcknowledged int

func run(seed int64, operations, crashes int) error {
	projectDir, err := projectDirectory()
	if err != nil {
		return err
	}
	tempDir, err := os.MkdirTemp("", "queuecheck-")
	if err != nil {
		return fmt.Errorf("create temporary directory: %w", err)
	}
	defer os.RemoveAll(tempDir)

	serverPath := filepath.Join(tempDir, "workqueue")
	build := exec.Command("go", "build", "-o", serverPath, "./cmd/workqueue")
	build.Dir = projectDir
	if output, err := build.CombinedOutput(); err != nil {
		return fmt.Errorf("build workqueue: %w\n%s", err, strings.TrimSpace(string(output)))
	}
	port, err := availablePort()
	if err != nil {
		return err
	}
	queue := &checker{
		client:     &http.Client{Timeout: 5 * time.Second},
		baseURL:    "http://127.0.0.1:" + strconv.Itoa(port),
		worker:     "queuecheck-worker",
		accepted:   make(map[string]acceptedRequest),
		byID:       make(map[string]string),
		acked:      make(map[string]bool),
		leased:     make(map[string]leaseToken),
		serverLog:  filepath.Join(tempDir, "server.log"),
		journal:    filepath.Join(tempDir, "queue.journal"),
		serverPath: serverPath,
		port:       port,
	}
	if err := queue.start(); err != nil {
		return err
	}
	defer queue.stop(true)

	seedRNG := rand.New(rand.NewSource(seed))
	boundaryRNG := rand.New(rand.NewSource(seed ^ 0x5deece66d))
	boundaries := selectBoundaries(boundaryRNG, operations, crashes)
	boundarySet := make(map[int]bool, len(boundaries))
	for _, boundary := range boundaries {
		boundarySet[boundary] = true
	}
	nextKey := 0
	for operation := 1; operation <= operations; operation++ {
		choice := seedRNG.Intn(100)
		switch {
		case choice < 45:
			if len(queue.accepted) > 0 && seedRNG.Intn(5) == 0 {
				keys := sortedKeys(queue.accepted)
				if err := queue.enqueue(keys[seedRNG.Intn(len(keys))], nil); err != nil {
					return fmt.Errorf("operation %d duplicate enqueue: %w", operation, err)
				}
			} else {
				key := fmt.Sprintf("task-%08d", nextKey)
				payload, _ := json.Marshal(map[string]int64{"seed": seed, "sequence": int64(nextKey)})
				if err := queue.enqueue(key, payload); err != nil {
					return fmt.Errorf("operation %d enqueue: %w", operation, err)
				}
				nextKey++
			}
		case choice < 78:
			if _, err := queue.lease(500); err != nil {
				return fmt.Errorf("operation %d lease: %w", operation, err)
			}
		default:
			if len(queue.leased) > 0 {
				ids := sortedIDs(queue.leased)
				token := queue.leased[ids[seedRNG.Intn(len(ids))]]
				if err := queue.ack(token, false); err != nil {
					return fmt.Errorf("operation %d ack: %w", operation, err)
				}
			}
		}
		if boundarySet[operation] {
			if err := queue.crashAndRecover(operation); err != nil {
				return fmt.Errorf("crash boundary %d: %w", operation, err)
			}
		}
	}

	if err := queue.verifyAllReceipts(); err != nil {
		return fmt.Errorf("final enqueue receipt check: %w", err)
	}
	if err := queue.drainAccepted(); err != nil {
		return fmt.Errorf("final delivery drain: %w", err)
	}
	if err := queue.verifyAllReceipts(); err != nil {
		return fmt.Errorf("post-drain enqueue receipt check: %w", err)
	}
	if err := queue.stop(false); err != nil {
		return err
	}
	if err := queue.start(); err != nil {
		return fmt.Errorf("restart after graceful shutdown: %w", err)
	}
	if delivery, err := queue.lease(10); err != nil {
		return fmt.Errorf("check acknowledgements after graceful shutdown: %w", err)
	} else if delivery != nil {
		return fmt.Errorf("acknowledged item %q reappeared after graceful shutdown", delivery.ID)
	}
	if err := queue.stop(false); err != nil {
		return err
	}
	lastAccepted = len(queue.accepted)
	lastAcknowledged = len(queue.acked)
	return nil
}

func projectDirectory() (string, error) {
	_, source, _, ok := runtime.Caller(0)
	if !ok {
		return "", errors.New("locate queuecheck source")
	}
	return filepath.Clean(filepath.Join(filepath.Dir(source), "..", "..")), nil
}

func availablePort() (int, error) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return 0, fmt.Errorf("reserve loopback port: %w", err)
	}
	defer listener.Close()
	address, ok := listener.Addr().(*net.TCPAddr)
	if !ok {
		return 0, errors.New("resolve loopback port")
	}
	return address.Port, nil
}

func selectBoundaries(rng *rand.Rand, operations, crashes int) []int {
	if crashes == 0 {
		return nil
	}
	permutation := rng.Perm(operations)
	boundaries := make([]int, crashes)
	for index := range boundaries {
		boundaries[index] = permutation[index] + 1
	}
	sort.Ints(boundaries)
	return boundaries
}

func (c *checker) start() error {
	c.client.CloseIdleConnections()
	logFile, err := os.OpenFile(c.serverLog, os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600)
	if err != nil {
		return fmt.Errorf("open server log: %w", err)
	}
	command := exec.Command(c.serverPath,
		"--listen", fmt.Sprintf("127.0.0.1:%d", c.port),
		"--data", c.journal,
	)
	command.Stdout = logFile
	command.Stderr = logFile
	if err := command.Start(); err != nil {
		logFile.Close()
		return fmt.Errorf("start workqueue: %w", err)
	}
	logFile.Close()
	c.server = command
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		response, err := c.request(http.MethodGet, "/healthz", nil)
		if err == nil {
			response.Body.Close()
			if response.StatusCode == http.StatusOK {
				return nil
			}
		}
		time.Sleep(20 * time.Millisecond)
	}
	return c.serverFailure("workqueue did not become healthy")
}

func (c *checker) stop(force bool) error {
	if c.server == nil || c.server.Process == nil {
		return nil
	}
	if force {
		_ = c.server.Process.Kill()
	} else {
		_ = c.server.Process.Signal(os.Interrupt)
	}
	wait := make(chan error, 1)
	go func() { wait <- c.server.Wait() }()
	select {
	case err := <-wait:
		if force && err != nil {
			return nil
		}
		if !force && err != nil {
			return fmt.Errorf("graceful server shutdown: %w", err)
		}
	case <-time.After(3 * time.Second):
		_ = c.server.Process.Kill()
		<-wait
		if !force {
			return errors.New("workqueue did not stop after interrupt")
		}
	}
	c.server = nil
	return nil
}

func (c *checker) serverFailure(message string) error {
	contents, _ := os.ReadFile(c.serverLog)
	return fmt.Errorf("%s: %s", message, strings.TrimSpace(string(contents)))
}

func (c *checker) request(method, path string, body any) (*http.Response, error) {
	var bodyReader io.Reader
	if body != nil {
		encoded, err := json.Marshal(body)
		if err != nil {
			return nil, err
		}
		bodyReader = bytes.NewReader(encoded)
	}
	request, err := http.NewRequestWithContext(context.Background(), method, c.baseURL+path, bodyReader)
	if err != nil {
		return nil, err
	}
	if body != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	return c.client.Do(request)
}

func (c *checker) enqueue(key string, payload json.RawMessage) error {
	if payload == nil {
		payload = c.accepted[key].Payload
	}
	response, err := c.request(http.MethodPost, "/v1/enqueue", map[string]any{"key": key, "payload": payload})
	if err != nil {
		return err
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK && response.StatusCode != http.StatusCreated {
		contents, _ := io.ReadAll(response.Body)
		return fmt.Errorf("enqueue returned %s: %s", response.Status, strings.TrimSpace(string(contents)))
	}
	var result enqueueResponse
	if err := json.NewDecoder(response.Body).Decode(&result); err != nil {
		return fmt.Errorf("decode enqueue response: %w", err)
	}
	if result.Item.ID == "" || result.Item.Key != key {
		return fmt.Errorf("enqueue response has invalid item for key %q", key)
	}
	if previous, exists := c.accepted[key]; exists {
		if result.Item.ID != previous.Item.ID || !bytes.Equal(result.Item.Payload, previous.Payload) {
			return fmt.Errorf("deduplication changed item for key %q", key)
		}
		if !result.Deduplicated {
			return fmt.Errorf("duplicate enqueue for key %q was not marked deduplicated", key)
		}
		return nil
	}
	if existingKey, exists := c.byID[result.Item.ID]; exists {
		return fmt.Errorf("distinct keys %q and %q share item id %q", existingKey, key, result.Item.ID)
	}
	if !bytes.Equal(result.Item.Payload, payload) {
		return fmt.Errorf("enqueue response changed payload for key %q", key)
	}
	c.accepted[key] = acceptedRequest{Key: key, Payload: append(json.RawMessage(nil), payload...), Item: result.Item}
	c.byID[result.Item.ID] = key
	return nil
}

func (c *checker) lease(visibilityMS int) (*item, error) {
	response, err := c.request(http.MethodPost, "/v1/lease", map[string]any{
		"worker":        c.worker,
		"visibility_ms": visibilityMS,
	})
	if err != nil {
		return nil, err
	}
	defer response.Body.Close()
	if response.StatusCode == http.StatusNoContent {
		return nil, nil
	}
	if response.StatusCode != http.StatusOK {
		contents, _ := io.ReadAll(response.Body)
		return nil, fmt.Errorf("lease returned %s: %s", response.Status, strings.TrimSpace(string(contents)))
	}
	var leased item
	if err := json.NewDecoder(response.Body).Decode(&leased); err != nil {
		return nil, fmt.Errorf("decode lease response: %w", err)
	}
	if leased.ID == "" || leased.Key == "" || leased.Generation == 0 || leased.Attempts == 0 || leased.LeaseUntil.IsZero() {
		return nil, errors.New("lease response omitted id, key, generation, attempts, or lease deadline")
	}
	if _, exists := c.byID[leased.ID]; !exists {
		return nil, fmt.Errorf("lease returned unknown item id %q", leased.ID)
	}
	if c.acked[leased.ID] {
		return nil, fmt.Errorf("acknowledged item %q was delivered again", leased.ID)
	}
	if previous, exists := c.leased[leased.ID]; exists && leased.Generation <= previous.Generation {
		return nil, fmt.Errorf("item %q lease generation did not increase", leased.ID)
	}
	token := leaseToken{ID: leased.ID, Worker: c.worker, Generation: leased.Generation}
	c.leased[leased.ID] = token
	return &leased, nil
}

func (c *checker) ack(token leaseToken, requireStale bool) error {
	response, err := c.request(http.MethodPost, "/v1/ack", map[string]any{
		"id":         token.ID,
		"worker":     token.Worker,
		"generation": token.Generation,
	})
	if err != nil {
		return err
	}
	defer response.Body.Close()
	if requireStale {
		if response.StatusCode != http.StatusConflict {
			contents, _ := io.ReadAll(response.Body)
			return fmt.Errorf("stale ack returned %s, want 409: %s", response.Status, strings.TrimSpace(string(contents)))
		}
		return nil
	}
	if response.StatusCode == http.StatusNoContent {
		c.acked[token.ID] = true
		delete(c.leased, token.ID)
		return nil
	}
	if response.StatusCode == http.StatusConflict {
		delete(c.leased, token.ID)
		return nil
	}
	contents, _ := io.ReadAll(response.Body)
	return fmt.Errorf("ack returned %s: %s", response.Status, strings.TrimSpace(string(contents)))
}

func (c *checker) crashAndRecover(boundary int) error {
	leased, err := c.lease(10)
	if err != nil {
		return err
	}
	if leased == nil {
		key := fmt.Sprintf("crash-sentinel-%08d", boundary)
		payload, _ := json.Marshal(map[string]int{"crash_boundary": boundary})
		if err := c.enqueue(key, payload); err != nil {
			return err
		}
		deadline := time.Now().Add(2 * time.Second)
		for leased == nil && time.Now().Before(deadline) {
			leased, err = c.lease(10)
			if err != nil {
				return err
			}
			if leased == nil {
				time.Sleep(5 * time.Millisecond)
			}
		}
		if leased == nil {
			return errors.New("could not lease crash sentinel")
		}
	}
	oldToken := c.leased[leased.ID]
	if err := c.stop(true); err != nil {
		return err
	}
	if err := c.start(); err != nil {
		return err
	}
	if err := c.verifyAllReceipts(); err != nil {
		return fmt.Errorf("accepted enqueue lost after restart: %w", err)
	}

	deadline := leased.LeaseUntil.Add(retryDelay(leased.Attempts)).Add(time.Second)
	for time.Now().Before(deadline) {
		delivery, err := c.lease(100)
		if err != nil {
			return err
		}
		if delivery == nil {
			time.Sleep(5 * time.Millisecond)
			continue
		}
		current := c.leased[delivery.ID]
		if delivery.ID == oldToken.ID {
			if delivery.Generation <= oldToken.Generation {
				return fmt.Errorf("recovered item %q generation %d did not fence pre-crash generation %d", delivery.ID, delivery.Generation, oldToken.Generation)
			}
			if err := c.ack(oldToken, true); err != nil {
				return err
			}
			return c.ack(current, false)
		}
		if err := c.ack(current, false); err != nil {
			return err
		}
	}
	return fmt.Errorf("leased item %q was not redelivered after restart", oldToken.ID)
}

func retryDelay(attempt uint32) time.Duration {
	delay := 100 * time.Millisecond
	for current := uint32(1); current < attempt && delay < 30*time.Second; current++ {
		if delay > 15*time.Second {
			return 30 * time.Second
		}
		delay *= 2
	}
	if delay > 30*time.Second {
		return 30 * time.Second
	}
	return delay
}

func (c *checker) verifyAllReceipts() error {
	for _, key := range sortedKeys(c.accepted) {
		request := c.accepted[key]
		response, err := c.request(http.MethodPost, "/v1/enqueue", map[string]any{"key": key, "payload": request.Payload})
		if err != nil {
			return fmt.Errorf("key %q: %w", key, err)
		}
		if response.StatusCode != http.StatusOK && response.StatusCode != http.StatusCreated {
			contents, _ := io.ReadAll(response.Body)
			response.Body.Close()
			return fmt.Errorf("key %q returned %s after restart: %s", key, response.Status, strings.TrimSpace(string(contents)))
		}
		var result enqueueResponse
		decodeErr := json.NewDecoder(response.Body).Decode(&result)
		response.Body.Close()
		if decodeErr != nil {
			return fmt.Errorf("key %q response decode: %w", key, decodeErr)
		}
		if !result.Deduplicated || result.Item.ID != request.Item.ID || !bytes.Equal(result.Item.Payload, request.Payload) {
			return fmt.Errorf("key %q lost or changed its accepted enqueue across restart", key)
		}
	}
	return nil
}

func (c *checker) drainAccepted() error {
	deadline := time.Now().Add(30 * time.Second)
	for len(c.acked) < len(c.accepted) && time.Now().Before(deadline) {
		delivery, err := c.lease(100)
		if err != nil {
			return err
		}
		if delivery == nil {
			time.Sleep(5 * time.Millisecond)
			continue
		}
		if err := c.ack(c.leased[delivery.ID], false); err != nil {
			return err
		}
	}
	if len(c.acked) != len(c.accepted) {
		pending := make([]string, 0)
		for key, request := range c.accepted {
			if !c.acked[request.Item.ID] {
				pending = append(pending, key)
			}
		}
		sort.Strings(pending)
		return fmt.Errorf("delivery timeout with %d accepted items pending, first keys %v", len(pending), pending[:min(5, len(pending))])
	}
	return nil
}

func sortedKeys(values map[string]acceptedRequest) []string {
	keys := make([]string, 0, len(values))
	for key := range values {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}

func sortedIDs(values map[string]leaseToken) []string {
	ids := make([]string, 0, len(values))
	for id := range values {
		ids = append(ids, id)
	}
	sort.Strings(ids)
	return ids
}

func fatalf(format string, args ...any) {
	fmt.Fprintf(os.Stderr, "queuecheck: "+format+"\n", args...)
	os.Exit(1)
}
