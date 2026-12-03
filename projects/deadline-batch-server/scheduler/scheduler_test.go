package scheduler

import (
	"context"
	"errors"
	"fmt"
	"sync"
	"testing"
	"time"
)

type backendFunc func(context.Context, []Request) ([]Result, error)

func (f backendFunc) Infer(ctx context.Context, requests []Request) ([]Result, error) {
	return f(ctx, requests)
}

func TestBatchesCompatibleRequestsAndDemultiplexesResults(t *testing.T) {
	seen := make(chan []Request, 1)
	backend := backendFunc(func(_ context.Context, requests []Request) ([]Result, error) {
		seen <- append([]Request(nil), requests...)
		return []Result{
			{ID: requests[1].ID, Output: []float64{float64(len(requests[1].Input))}},
			{ID: requests[0].ID, Output: []float64{float64(len(requests[0].Input))}},
		}, nil
	})
	s, err := New(Config{MaxQueue: 8, MaxBatchSize: 2, MaxWait: 100 * time.Millisecond}, backend)
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()

	results := make(chan completion, 2)
	for _, request := range []Request{
		{ID: "one", Tenant: "a", CompatibilityKey: "dense:2", Input: []float64{1}},
		{ID: "two", Tenant: "b", CompatibilityKey: "dense:2", Input: []float64{1, 2}},
	} {
		request := request
		go func() {
			result, submitErr := s.Submit(context.Background(), request)
			results <- completion{result: result, err: submitErr}
		}()
	}

	select {
	case batch := <-seen:
		if len(batch) != 2 || batch[0].CompatibilityKey != batch[1].CompatibilityKey {
			t.Fatalf("backend received incompatible batch: %#v", batch)
		}
	case <-time.After(time.Second):
		t.Fatal("compatible requests did not form a batch")
	}

	got := make(map[string]Result)
	for range 2 {
		select {
		case response := <-results:
			if response.err != nil {
				t.Fatal(response.err)
			}
			got[response.result.ID] = response.result
		case <-time.After(time.Second):
			t.Fatal("request did not complete")
		}
	}
	if got["one"].Output[0] != 1 || got["two"].Output[0] != 2 {
		t.Fatalf("results were not demultiplexed by ID: %#v", got)
	}
}

func TestQueuedCancellationRemovesWorkAndQueueIsBounded(t *testing.T) {
	entered := make(chan []Request, 1)
	release := make(chan struct{})
	var callsMu sync.Mutex
	var calls []string
	backend := backendFunc(func(_ context.Context, requests []Request) ([]Result, error) {
		entered <- append([]Request(nil), requests...)
		<-release
		callsMu.Lock()
		for _, request := range requests {
			calls = append(calls, request.ID)
		}
		callsMu.Unlock()
		results := make([]Result, len(requests))
		for i, request := range requests {
			results[i] = Result{ID: request.ID, Output: request.Input}
		}
		return results, nil
	})
	s, err := New(Config{MaxQueue: 1, MaxBatchSize: 1}, backend)
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()

	firstDone := make(chan error, 1)
	go func() {
		_, err := s.Submit(context.Background(), Request{ID: "running", Tenant: "a", CompatibilityKey: "k"})
		firstDone <- err
	}()
	select {
	case <-entered:
	case <-time.After(time.Second):
		t.Fatal("first request did not enter the backend")
	}

	ctx, cancel := context.WithCancel(context.Background())
	secondDone := make(chan error, 1)
	go func() {
		_, err := s.Submit(ctx, Request{ID: "cancelled", Tenant: "b", CompatibilityKey: "k"})
		secondDone <- err
	}()
	deadline := time.Now().Add(time.Second)
	for s.Stats().QueueDepth != 1 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	if s.Stats().QueueDepth != 1 {
		t.Fatal("second request was not admitted to the waiting queue")
	}
	if _, err := s.Submit(context.Background(), Request{ID: "overflow", Tenant: "c", CompatibilityKey: "k"}); !errors.Is(err, ErrQueueFull) {
		t.Fatalf("expected bounded-queue rejection, got %v", err)
	}
	cancel()
	if err := <-secondDone; !errors.Is(err, context.Canceled) {
		t.Fatalf("expected queued cancellation, got %v", err)
	}
	close(release)
	if err := <-firstDone; err != nil {
		t.Fatal(err)
	}
	if err := s.Close(); err != nil {
		t.Fatal(err)
	}

	callsMu.Lock()
	defer callsMu.Unlock()
	if len(calls) != 1 || calls[0] != "running" {
		t.Fatalf("cancelled request reached the backend: %v", calls)
	}
	stats := s.Stats()
	if stats.QueueDepth != 0 || stats.Cancelled != 1 || stats.Rejected != 1 {
		t.Fatalf("unexpected counters after cancellation and rejection: %+v", stats)
	}
}

func TestDeficitRoundRobinServesTenants(t *testing.T) {
	entered := make(chan struct{}, 1)
	release := make(chan struct{})
	order := make(chan string, 7)
	backend := backendFunc(func(_ context.Context, requests []Request) ([]Result, error) {
		if requests[0].ID == "hold" {
			select {
			case entered <- struct{}{}:
			default:
			}
			<-release
		}
		order <- requests[0].Tenant
		return []Result{{ID: requests[0].ID}}, nil
	})
	s, err := New(Config{MaxQueue: 8, MaxBatchSize: 1, TenantQuantum: 1}, backend)
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()

	firstDone := make(chan struct{})
	go func() {
		_, _ = s.Submit(context.Background(), Request{ID: "hold", Tenant: "a", CompatibilityKey: "k"})
		close(firstDone)
	}()
	select {
	case <-entered:
	case <-time.After(time.Second):
		t.Fatal("hold request did not block in backend")
	}

	var submissions sync.WaitGroup
	for index, tenant := range []string{"a", "a", "a", "b", "b", "b"} {
		tenant := tenant
		requestID := fmt.Sprintf("request-%d", index)
		submissions.Add(1)
		go func() {
			defer submissions.Done()
			_, _ = s.Submit(context.Background(), Request{ID: requestID, Tenant: tenant, CompatibilityKey: "k"})
		}()
	}
	deadline := time.Now().Add(time.Second)
	for s.Stats().QueueDepth != 6 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	if s.Stats().QueueDepth != 6 {
		t.Fatal("tenant requests were not all admitted")
	}
	close(release)
	submissions.Wait()
	<-firstDone

	for range 6 {
		select {
		case <-order:
		case <-time.After(time.Second):
			t.Fatal("queued request did not finish")
		}
	}
	stats := s.Stats()
	if stats.TenantService["a"] != 4 || stats.TenantService["b"] != 3 {
		t.Fatalf("DRR did not preserve equal tenant service: %+v", stats.TenantService)
	}
}

func TestEarliestDeadlineWinsWithinTenantQueue(t *testing.T) {
	entered := make(chan struct{}, 1)
	release := make(chan struct{})
	completed := make(chan string, 3)
	backend := backendFunc(func(_ context.Context, requests []Request) ([]Result, error) {
		request := requests[0]
		if request.ID == "hold" {
			entered <- struct{}{}
			<-release
		}
		completed <- request.ID
		return []Result{{ID: request.ID}}, nil
	})
	s, err := New(Config{MaxQueue: 3, MaxBatchSize: 1}, backend)
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()

	var submissions sync.WaitGroup
	for _, request := range []Request{
		{ID: "hold", Tenant: "tenant", CompatibilityKey: "k"},
		{ID: "relaxed", Tenant: "tenant", CompatibilityKey: "k", Deadline: time.Now().Add(time.Minute)},
		{ID: "urgent", Tenant: "tenant", CompatibilityKey: "k", Deadline: time.Now().Add(time.Second)},
	} {
		request := request
		submissions.Add(1)
		go func() {
			defer submissions.Done()
			_, _ = s.Submit(context.Background(), request)
		}()
		if request.ID == "hold" {
			select {
			case <-entered:
			case <-time.After(time.Second):
				t.Fatal("hold request did not enter backend")
			}
		}
	}
	deadline := time.Now().Add(time.Second)
	for s.Stats().QueueDepth != 2 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	if s.Stats().QueueDepth != 2 {
		t.Fatal("deadline requests were not queued")
	}
	close(release)
	submissions.Wait()
	var got []string
	for range 3 {
		got = append(got, <-completed)
	}
	if got[0] != "hold" || got[1] != "urgent" || got[2] != "relaxed" {
		t.Fatalf("requests were not selected by earliest deadline: %v", got)
	}
}

func TestBackendFailureAndMalformedResultsPropagate(t *testing.T) {
	backendErr := errors.New("backend failure")
	for name, backend := range map[string]Backend{
		"failure": backendFunc(func(context.Context, []Request) ([]Result, error) { return nil, backendErr }),
		"malformed": backendFunc(func(_ context.Context, requests []Request) ([]Result, error) {
			return []Result{{ID: "wrong"}}, nil
		}),
	} {
		t.Run(name, func(t *testing.T) {
			s, err := New(Config{MaxQueue: 1, MaxBatchSize: 1}, backend)
			if err != nil {
				t.Fatal(err)
			}
			defer s.Close()
			_, err = s.Submit(context.Background(), Request{ID: "one", Tenant: "a", CompatibilityKey: "k"})
			if name == "failure" && !errors.Is(err, backendErr) {
				t.Fatalf("backend error was not propagated: %v", err)
			}
			if name == "malformed" && !errors.Is(err, ErrInvalidBackendResult) {
				t.Fatalf("invalid response was not rejected: %v", err)
			}
		})
	}
}
