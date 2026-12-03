package main

import "testing"

func TestAnalyzeReportsReturnedAddressAndClosureCapture(t *testing.T) {
	report, err := Analyze("testdata/fixture")
	if err != nil {
		t.Fatal(err)
	}

	found := map[string]bool{}
	for _, site := range report.Sites {
		found[site.Function+":"+site.Cause] = true
		if site.Function == "LocalOnly" || site.Function == "LocalPointerOnly" {
			t.Errorf("non-escaping local value was reported: %+v", site)
		}
	}
	for _, key := range []string{
		"ReturnedAddress:returned_address",
		"CapturedClosure:closure_capture",
		"InterfaceReturn:interface_conversion",
	} {
		if !found[key] {
			t.Errorf("missing escape site %q in %+v", key, report.Sites)
		}
	}
}

func TestCompareAttributesCauseChangesWithWorkloadWeights(t *testing.T) {
	before := Report{Package: "p", Sites: []Site{{File: "p.go", Line: 4, Function: "Build", Value: "v", Cause: "unknown_call"}}}
	after := Report{Package: "p", Sites: []Site{{File: "p.go", Line: 4, Function: "Build", Value: "v", Cause: "returned_address"}}}
	result := compare(before, after, map[string]int64{"Build": 12})
	if result.Totals.Changed != 1 || len(result.Changes) != 1 {
		t.Fatalf("expected one changed site, got %+v", result)
	}
	change := result.Changes[0]
	if change.Status != "changed" || change.BeforeCause != "unknown_call" || change.EstimatedBefore != 12 || change.EstimatedAfter != 12 {
		t.Fatalf("unexpected weighted change: %+v", change)
	}
}
