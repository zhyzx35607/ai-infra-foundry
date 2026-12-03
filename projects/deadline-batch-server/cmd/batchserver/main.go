package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"math"
	"math/rand"
	"net"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"

	"deadlinebatch/backend"
	"deadlinebatch/httpapi"
	"deadlinebatch/scheduler"
)

const (
	inputDimension  = 8
	outputDimension = 4
	compatibility   = "dense-f64-v1"
)

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run(args []string) error {
	if len(args) == 0 {
		return usageError()
	}
	switch args[0] {
	case "serve":
		return runServe(args[1:])
	case "load":
		return runLoad(args[1:])
	case "verify":
		return runVerify(args[1:])
	case "help", "-h", "--help":
		printUsage()
		return nil
	default:
		return usageError()
	}
}

func usageError() error {
	return errors.New("usage: batchserver {serve|load|verify} [flags]")
}

func printUsage() {
	fmt.Fprintln(os.Stdout, "batchserver serve [--listen 127.0.0.1:8080] [--queue-limit 1024] [--batch-size 16] [--max-wait 5ms] [--seed 49]")
	fmt.Fprintln(os.Stdout, "batchserver load [--addr http://127.0.0.1:8080] [--requests 1000] [--tenants 4] [--concurrency 32] [--seed 49]")
	fmt.Fprintln(os.Stdout, "batchserver verify [--seed 49] [--requests 5000] [--tenants 4]")
}

func runServe(args []string) error {
	flags := flag.NewFlagSet("serve", flag.ContinueOnError)
	listen := flags.String("listen", "127.0.0.1:8080", "HTTP listen address")
	queueLimit := flags.Int("queue-limit", 1024, "maximum queued requests")
	batchSize := flags.Int("batch-size", 16, "maximum requests per backend batch")
	maxWait := flags.Duration("max-wait", 5*time.Millisecond, "maximum time to wait for a batch to fill")
	quantum := flags.Int("tenant-quantum", 1, "deficit round-robin quantum in requests")
	seed := flags.Int64("seed", 49, "deterministic model seed")
	if err := flags.Parse(args); err != nil {
		return err
	}
	model, err := newModel(*seed)
	if err != nil {
		return err
	}
	engine, err := scheduler.New(scheduler.Config{
		MaxQueue: *queueLimit, MaxBatchSize: *batchSize,
		MaxWait: *maxWait, TenantQuantum: *quantum,
	}, model)
	if err != nil {
		return err
	}
	defer engine.Close()
	server := &http.Server{
		Addr: *listen, Handler: httpapi.New(engine),
		ReadHeaderTimeout: 5 * time.Second, IdleTimeout: 60 * time.Second,
	}
	listener, err := net.Listen("tcp", *listen)
	if err != nil {
		return err
	}
	serveErr := make(chan error, 1)
	go func() { serveErr <- server.Serve(listener) }()
	fmt.Fprintf(os.Stdout, "listening on http://%s\n", listener.Addr())
	stop, stopSignal := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stopSignal()
	select {
	case err := <-serveErr:
		if errors.Is(err, http.ErrServerClosed) {
			return nil
		}
		return err
	case <-stop.Done():
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		return server.Shutdown(ctx)
	}
}

type loadSummary struct {
	Requests            int                `json:"requests"`
	Accepted            int64              `json:"accepted"`
	Rejected            int64              `json:"rejected"`
	DeadlineMisses      int64              `json:"deadline_misses"`
	OtherErrors         int64              `json:"other_errors"`
	OutputMismatches    int64              `json:"output_mismatches"`
	AverageQueueDelayMS float64            `json:"average_queue_delay_ms"`
	AverageBatchFill    float64            `json:"average_batch_fill"`
	TenantServiceShares map[string]float64 `json:"tenant_service_shares"`
	Scheduler           scheduler.Stats    `json:"scheduler"`
}

func runLoad(args []string) error {
	flags := flag.NewFlagSet("load", flag.ContinueOnError)
	addr := flags.String("addr", "http://127.0.0.1:8080", "server base URL")
	count := flags.Int("requests", 1000, "number of requests")
	tenants := flags.Int("tenants", 4, "number of tenants")
	concurrency := flags.Int("concurrency", 32, "simultaneous client requests")
	seed := flags.Int64("seed", 49, "input/model seed")
	deadline := flags.Duration("deadline", 5*time.Second, "per-request absolute deadline budget")
	maxBatch := flags.Int("batch-size", 16, "configured maximum batch size, used for fill reporting")
	if err := flags.Parse(args); err != nil {
		return err
	}
	if err := validateLoadArgs(*count, *tenants, *concurrency, *deadline, *maxBatch); err != nil {
		return err
	}
	model, err := newModel(*seed)
	if err != nil {
		return err
	}
	transport := &http.Transport{MaxIdleConns: *concurrency, MaxIdleConnsPerHost: *concurrency}
	client := &http.Client{Transport: transport, Timeout: *deadline + 2*time.Second}
	defer transport.CloseIdleConnections()

	type outcome struct {
		status int
		result scheduler.Result
		input  []float64
		err    error
	}
	outcomes := make(chan outcome, *count)
	semaphore := make(chan struct{}, *concurrency)
	var workers sync.WaitGroup
	for i := 0; i < *count; i++ {
		semaphore <- struct{}{}
		workers.Add(1)
		go func(index int) {
			defer workers.Done()
			defer func() { <-semaphore }()
			input := requestInput(*seed, index)
			req := makeRequest(index, *tenants, input, time.Now().Add(*deadline))
			result, status, err := sendInference(context.Background(), client, *addr, req)
			outcomes <- outcome{status: status, result: result, input: input, err: err}
		}(i)
	}
	workers.Wait()
	close(outcomes)
	var accepted, rejected, misses, otherErrors, mismatches int64
	for outcome := range outcomes {
		switch {
		case outcome.err != nil:
			otherErrors++
		case outcome.status == http.StatusOK:
			accepted++
			if !sameOutput(outcome.result.Output, reference(*model, outcome.input)) {
				mismatches++
			}
		case outcome.status == http.StatusTooManyRequests:
			rejected++
		case outcome.status == http.StatusRequestTimeout:
			misses++
		default:
			otherErrors++
		}
	}
	stats, err := fetchStats(client, *addr)
	if err != nil {
		return err
	}
	summary := summarize(*count, accepted, rejected, misses, otherErrors, mismatches, stats, *maxBatch)
	if err := json.NewEncoder(os.Stdout).Encode(summary); err != nil {
		return err
	}
	return nil
}

func validateLoadArgs(count, tenants, concurrency int, deadline time.Duration, batchSize int) error {
	if count < 1 || tenants < 1 || concurrency < 1 || deadline <= 0 || batchSize < 1 {
		return errors.New("requests, tenants, concurrency, deadline, and batch-size must be positive")
	}
	return nil
}

func summarize(requests int, accepted, rejected, misses, otherErrors, mismatches int64, stats scheduler.Stats, maxBatch int) loadSummary {
	averageQueueDelayMS := float64(0)
	if stats.QueueDelayCount > 0 {
		averageQueueDelayMS = float64(stats.QueueDelayTotal) / float64(stats.QueueDelayCount) / float64(time.Millisecond)
	}
	averageBatchFill := float64(0)
	if stats.Batches > 0 {
		averageBatchFill = float64(stats.BatchSizeTotal) / float64(stats.Batches) / float64(maxBatch)
	}
	shares := make(map[string]float64, len(stats.TenantService))
	var total uint64
	for _, served := range stats.TenantService {
		total += served
	}
	if total > 0 {
		for tenant, served := range stats.TenantService {
			shares[tenant] = float64(served) / float64(total)
		}
	}
	return loadSummary{
		Requests: requests, Accepted: accepted, Rejected: rejected,
		DeadlineMisses: misses, OtherErrors: otherErrors, OutputMismatches: mismatches,
		AverageQueueDelayMS: averageQueueDelayMS, AverageBatchFill: averageBatchFill,
		TenantServiceShares: shares, Scheduler: stats,
	}
}

func runVerify(args []string) error {
	flags := flag.NewFlagSet("verify", flag.ContinueOnError)
	seed := flags.Int64("seed", 49, "deterministic model seed")
	count := flags.Int("requests", 5000, "number of loopback inference requests")
	tenants := flags.Int("tenants", 4, "number of tenants")
	if err := flags.Parse(args); err != nil {
		return err
	}
	if *count < 1 || *tenants < 1 {
		return errors.New("requests and tenants must be positive")
	}
	model, err := newModel(*seed)
	if err != nil {
		return err
	}
	config := scheduler.Config{MaxQueue: 4096, MaxBatchSize: 16, MaxWait: 2 * time.Millisecond, TenantQuantum: 1}
	engine, err := scheduler.New(config, model)
	if err != nil {
		return err
	}
	address, closeServer, err := startLoopbackServer(engine)
	if err != nil {
		_ = engine.Close()
		return err
	}
	defer closeServer()
	defer engine.Close()
	if err := verifyLoopbackOutputs(address, *count, *tenants, *seed, model); err != nil {
		return err
	}
	if err := verifyQueueAndCancellation(*seed); err != nil {
		return err
	}
	stats := engine.Stats()
	summary := summarize(*count, int64(stats.Accepted), int64(stats.Rejected), int64(stats.DeadlineMisses), 0, 0, stats, config.MaxBatchSize)
	fmt.Fprintf(os.Stdout, "verification passed\n")
	return json.NewEncoder(os.Stdout).Encode(summary)
}

func verifyLoopbackOutputs(address string, count, tenants int, seed int64, model *backend.DenseLinear) error {
	transport := &http.Transport{MaxIdleConns: 64, MaxIdleConnsPerHost: 64}
	client := &http.Client{Transport: transport, Timeout: 20 * time.Second}
	defer transport.CloseIdleConnections()
	var next atomic.Int64
	var workers sync.WaitGroup
	failure := make(chan error, 1)
	const concurrency = 32
	for worker := 0; worker < concurrency; worker++ {
		workers.Add(1)
		go func() {
			defer workers.Done()
			for {
				index := int(next.Add(1) - 1)
				if index >= count {
					return
				}
				input := requestInput(seed, index)
				req := makeRequest(index, tenants, input, time.Now().Add(15*time.Second))
				result, status, err := sendInference(context.Background(), client, address, req)
				if err != nil || status != http.StatusOK {
					if err == nil {
						err = fmt.Errorf("request %s received HTTP %d", req.ID, status)
					}
					select {
					case failure <- err:
					default:
					}
					return
				}
				if result.ID != req.ID || !sameOutput(result.Output, reference(*model, input)) {
					select {
					case failure <- fmt.Errorf("request %s received a mismatched result", req.ID):
					default:
					}
					return
				}
			}
		}()
	}
	workers.Wait()
	select {
	case err := <-failure:
		return err
	default:
	}
	return nil
}

func verifyQueueAndCancellation(seed int64) error {
	model, err := newModel(seed)
	if err != nil {
		return err
	}
	blocked := &blockingBackend{inner: model, started: make(chan struct{}), release: make(chan struct{})}
	engine, err := scheduler.New(scheduler.Config{MaxQueue: 1, MaxBatchSize: 1, MaxWait: 0, TenantQuantum: 1}, blocked)
	if err != nil {
		return err
	}
	address, closeServer, err := startLoopbackServer(engine)
	if err != nil {
		_ = engine.Close()
		return err
	}
	defer closeServer()
	defer engine.Close()
	transport := &http.Transport{MaxIdleConns: 4, MaxIdleConnsPerHost: 4}
	client := &http.Client{Transport: transport, Timeout: 5 * time.Second}
	defer transport.CloseIdleConnections()

	firstDone := make(chan error, 1)
	first := newRequest("cancel-first", "tenant-0", requestInput(seed, 0), time.Now().Add(4*time.Second))
	go func() {
		result, status, err := sendInference(context.Background(), client, address, first)
		if err == nil && (status != http.StatusOK || result.ID != first.ID || !sameOutput(result.Output, reference(*model, first.Input))) {
			err = fmt.Errorf("first request failed verification with HTTP %d", status)
		}
		firstDone <- err
	}()
	select {
	case <-blocked.started:
	case <-time.After(2 * time.Second):
		return errors.New("first request did not enter backend")
	}

	secondContext, cancelSecond := context.WithCancel(context.Background())
	second := newRequest("cancel-second", "tenant-1", requestInput(seed, 1), time.Now().Add(4*time.Second))
	secondDone := make(chan error, 1)
	go func() {
		_, _, err := sendInference(secondContext, client, address, second)
		secondDone <- err
	}()
	if err := waitForQueueDepth(engine, 1, time.Second); err != nil {
		cancelSecond()
		close(blocked.release)
		return fmt.Errorf("second request did not enter the bounded queue: %w", err)
	}
	if depth := engine.Stats().QueueDepth; depth > 1 {
		cancelSecond()
		close(blocked.release)
		return fmt.Errorf("queue bound exceeded: depth=%d capacity=1", depth)
	}

	third := newRequest("queue-overflow", "tenant-2", requestInput(seed, 2), time.Now().Add(4*time.Second))
	_, status, err := sendInference(context.Background(), client, address, third)
	if err != nil || status != http.StatusTooManyRequests {
		cancelSecond()
		close(blocked.release)
		return fmt.Errorf("request beyond queue capacity was not rejected, status=%d err=%v", status, err)
	}
	cancelSecond()
	select {
	case <-secondDone:
	case <-time.After(2 * time.Second):
		close(blocked.release)
		return errors.New("cancelled HTTP request did not return")
	}
	if err := waitForCancellation(engine, 1, time.Second); err != nil {
		close(blocked.release)
		return fmt.Errorf("queued request cancellation was not observed: %w", err)
	}
	close(blocked.release)
	select {
	case err := <-firstDone:
		if err != nil {
			return err
		}
	case <-time.After(3 * time.Second):
		return errors.New("first request did not complete after backend release")
	}

	if err := waitForIdle(engine, time.Second); err != nil {
		return err
	}
	stats := engine.Stats()
	ids := blocked.requestIDs()
	if len(ids) != 1 || ids[0] != first.ID || stats.RequestsExecuted != 1 || stats.Cancelled != 1 {
		return fmt.Errorf("cancellation invariant failed: backend_ids=%v executed=%d cancelled=%d", ids, stats.RequestsExecuted, stats.Cancelled)
	}
	if stats.QueueDepth > stats.QueueCapacity {
		return fmt.Errorf("queue depth %d exceeds capacity %d", stats.QueueDepth, stats.QueueCapacity)
	}
	return nil
}

func waitForQueueDepth(engine *scheduler.Scheduler, target int, timeout time.Duration) error {
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		stats := engine.Stats()
		if stats.QueueDepth == target {
			return nil
		}
		if stats.QueueDepth > stats.QueueCapacity {
			return fmt.Errorf("queue depth %d exceeds capacity %d", stats.QueueDepth, stats.QueueCapacity)
		}
		time.Sleep(time.Millisecond)
	}
	return errors.New("timed out waiting for queue depth")
}

func waitForIdle(engine *scheduler.Scheduler, timeout time.Duration) error {
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		stats := engine.Stats()
		if stats.QueueDepth > stats.QueueCapacity {
			return fmt.Errorf("queue depth %d exceeds capacity %d", stats.QueueDepth, stats.QueueCapacity)
		}
		if stats.QueueDepth == 0 && stats.InFlight == 0 {
			time.Sleep(25 * time.Millisecond)
			stable := engine.Stats()
			if stable.QueueDepth == 0 && stable.InFlight == 0 {
				return nil
			}
		}
		time.Sleep(time.Millisecond)
	}
	return errors.New("scheduler did not become idle")
}

func waitForCancellation(engine *scheduler.Scheduler, target uint64, timeout time.Duration) error {
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		stats := engine.Stats()
		if stats.Cancelled >= target {
			return nil
		}
		time.Sleep(time.Millisecond)
	}
	return errors.New("timed out waiting for scheduler cancellation")
}

func startLoopbackServer(engine *scheduler.Scheduler) (string, func(), error) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return "", nil, err
	}
	server := &http.Server{Handler: httpapi.New(engine), ReadHeaderTimeout: 5 * time.Second}
	go func() { _ = server.Serve(listener) }()
	closeServer := func() {
		ctx, cancel := context.WithTimeout(context.Background(), time.Second)
		defer cancel()
		_ = server.Shutdown(ctx)
	}
	return "http://" + listener.Addr().String(), closeServer, nil
}

type blockingBackend struct {
	inner   *backend.DenseLinear
	started chan struct{}
	release chan struct{}
	once    sync.Once
	mu      sync.Mutex
	ids     []string
}

func (b *blockingBackend) Infer(ctx context.Context, requests []scheduler.Request) ([]scheduler.Result, error) {
	b.mu.Lock()
	for _, req := range requests {
		b.ids = append(b.ids, req.ID)
	}
	b.mu.Unlock()
	b.once.Do(func() { close(b.started) })
	select {
	case <-b.release:
	case <-ctx.Done():
		return nil, ctx.Err()
	}
	return b.inner.Infer(ctx, requests)
}

func (b *blockingBackend) requestIDs() []string {
	b.mu.Lock()
	defer b.mu.Unlock()
	return append([]string(nil), b.ids...)
}

func newModel(seed int64) (*backend.DenseLinear, error) {
	rng := rand.New(rand.NewSource(seed))
	weights := make([]float64, inputDimension*outputDimension)
	bias := make([]float64, outputDimension)
	for i := range weights {
		weights[i] = rng.Float64()*2 - 1
	}
	for i := range bias {
		bias[i] = rng.Float64()*2 - 1
	}
	return backend.NewDenseLinear(inputDimension, outputDimension, weights, bias)
}

func requestInput(seed int64, index int) []float64 {
	rng := rand.New(rand.NewSource(seed + int64(index+1)*0x5deece66d))
	input := make([]float64, inputDimension)
	for i := range input {
		input[i] = rng.Float64()*2 - 1
	}
	return input
}

func makeRequest(index, tenants int, input []float64, deadline time.Time) scheduler.Request {
	return newRequest(fmt.Sprintf("request-%06d", index), fmt.Sprintf("tenant-%d", index%tenants), input, deadline)
}

func newRequest(id, tenant string, input []float64, deadline time.Time) scheduler.Request {
	return scheduler.Request{ID: id, Tenant: tenant, CompatibilityKey: compatibility, Deadline: deadline, Input: input}
}

func sendInference(ctx context.Context, client *http.Client, address string, req scheduler.Request) (scheduler.Result, int, error) {
	body, err := json.Marshal(struct {
		ID               string    `json:"id"`
		Tenant           string    `json:"tenant"`
		CompatibilityKey string    `json:"compatibility_key"`
		Deadline         time.Time `json:"deadline"`
		Input            []float64 `json:"input"`
	}{req.ID, req.Tenant, req.CompatibilityKey, req.Deadline, req.Input})
	if err != nil {
		return scheduler.Result{}, 0, err
	}
	httpRequest, err := http.NewRequestWithContext(ctx, http.MethodPost, strings.TrimRight(address, "/")+"/v1/infer", bytes.NewReader(body))
	if err != nil {
		return scheduler.Result{}, 0, err
	}
	httpRequest.Header.Set("Content-Type", "application/json")
	response, err := client.Do(httpRequest)
	if err != nil {
		return scheduler.Result{}, 0, err
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK {
		return scheduler.Result{}, response.StatusCode, nil
	}
	var result scheduler.Result
	if err := json.NewDecoder(response.Body).Decode(&result); err != nil {
		return scheduler.Result{}, response.StatusCode, err
	}
	return result, response.StatusCode, nil
}

func fetchStats(client *http.Client, address string) (scheduler.Stats, error) {
	response, err := client.Get(strings.TrimRight(address, "/") + "/stats")
	if err != nil {
		return scheduler.Stats{}, err
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK {
		return scheduler.Stats{}, fmt.Errorf("stats endpoint returned HTTP %d", response.StatusCode)
	}
	var stats scheduler.Stats
	if err := json.NewDecoder(response.Body).Decode(&stats); err != nil {
		return scheduler.Stats{}, err
	}
	return stats, nil
}

func reference(model backend.DenseLinear, input []float64) []float64 {
	weights, bias := model.Parameters()
	outputDim := len(bias)
	output := make([]float64, outputDim)
	for row := 0; row < outputDim; row++ {
		value := bias[row]
		for column, x := range input {
			value += weights[row*len(input)+column] * x
		}
		output[row] = value
	}
	return output
}

func sameOutput(got, want []float64) bool {
	if len(got) != len(want) {
		return false
	}
	for i := range got {
		if math.Abs(got[i]-want[i]) > 1e-10*math.Max(1, math.Abs(want[i])) {
			return false
		}
	}
	return true
}
