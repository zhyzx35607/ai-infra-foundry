package shedder

import (
	"reflect"
	"strings"
	"testing"
)

func TestDeadlineAndTenantBounds(t *testing.T) {
	e, err := New(Config{Capacity: 1, QueueCapacity: 1, MaxTenants: 2, MaxOutstandingPerTenant: 2, MaxQueuedPerTenant: 1})
	if err != nil {
		t.Fatal(err)
	}
	request := func(id, tenant string, arrival, deadline, cost int64) Request {
		return Request{ID: id, Tenant: tenant, Method: "unary", Arrival: arrival, Deadline: deadline, EstimatedCost: cost}
	}
	if d := e.Admit(request("a", "one", 0, 20, 10)); d.Kind != Admit {
		t.Fatal(d)
	}
	if d := e.Admit(request("impossible", "two", 1, 3, 5)); d.Kind != Reject || d.Reason != "deadline_infeasible" {
		t.Fatalf("deadline decision: %+v", d)
	}
	if d := e.Admit(request("b", "two", 1, 20, 2)); d.Kind != Defer {
		t.Fatal(d)
	}
	if d := e.Admit(request("c", "third", 1, 20, 1)); d.Reason != "tenant_state_limit" {
		t.Fatal(d)
	}
	if e.TenantCount() != 2 || e.QueueLen() != 1 {
		t.Fatalf("unbounded state: tenants=%d queue=%d", e.TenantCount(), e.QueueLen())
	}
}

func TestReplayDeterministicAndVersioned(t *testing.T) {
	traceText := "{\"version\":1,\"request\":{\"id\":\"one\",\"tenant\":\"a\",\"method\":\"unary\",\"arrival\":0,\"deadline\":20,\"estimated_cost\":8,\"priority\":1}}\n" +
		"{\"version\":1,\"request\":{\"id\":\"late\",\"tenant\":\"b\",\"method\":\"unary\",\"arrival\":1,\"deadline\":2,\"estimated_cost\":8,\"priority\":0}}\n"
	trace, err := ReadTrace(strings.NewReader(traceText))
	if err != nil {
		t.Fatal(err)
	}
	cfg := Config{Capacity: 1, QueueCapacity: 2, MaxTenants: 2, MaxOutstandingPerTenant: 2, MaxQueuedPerTenant: 1}
	a, err := Replay("test", cfg, trace)
	if err != nil {
		t.Fatal(err)
	}
	b, err := Replay("test", cfg, trace)
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(a, b) {
		t.Fatal("replay changed between identical runs")
	}
	if a.Decisions[1].Reason != "deadline_infeasible" {
		t.Fatalf("missed impossible deadline: %+v", a.Decisions[1])
	}
}
