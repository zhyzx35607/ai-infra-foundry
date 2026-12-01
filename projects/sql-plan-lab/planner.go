package planner

import (
	"fmt"
	"math"
	"sort"
	"strings"
)

type Column struct {
	Name     string
	Distinct float64
	Indexed  bool
}
type Table struct {
	Name    string
	Rows    float64
	Columns map[string]Column
}
type Catalog struct{ Tables map[string]Table }

func (c Catalog) Table(name string) (Table, bool) {
	t, ok := c.Tables[strings.ToLower(name)]
	return t, ok
}

type Predicate struct {
	Column string
	Op     string
	Value  string
}
type Join struct {
	Left        string
	Right       string
	LeftColumn  string
	RightColumn string
}
type Query struct {
	Tables     []string
	Filters    map[string][]Predicate
	Joins      []Join
	Projection []string
}

type Plan struct {
	Kind       string
	Name       string
	Rows, Cost float64
	Detail     string
	Children   []*Plan
}

func (p *Plan) Explain() string { var b strings.Builder; explain(&b, p, 0); return b.String() }
func explain(b *strings.Builder, p *Plan, depth int) {
	fmt.Fprintf(b, "%s%s rows=%.2f cost=%.2f", strings.Repeat("  ", depth), p.Kind, p.Rows, p.Cost)
	if p.Name != "" {
		fmt.Fprintf(b, " %s", p.Name)
	}
	if p.Detail != "" {
		fmt.Fprintf(b, " (%s)", p.Detail)
	}
	b.WriteByte('\n')
	for _, c := range p.Children {
		explain(b, c, depth+1)
	}
}

type Logical struct {
	Kind       string
	Table      string
	Predicate  *Predicate
	Join       *Join
	Projection []string
	Children   []*Logical
}

func Parse(sql string) (*Logical, error) {
	q, err := parseSQL(sql)
	if err != nil {
		return nil, err
	}
	var root *Logical
	for _, t := range q.Tables {
		n := &Logical{Kind: "Scan", Table: t}
		for _, f := range q.Filters[t] {
			pred := f
			n = &Logical{Kind: "Filter", Predicate: &pred, Children: []*Logical{n}}
		}
		if root == nil {
			root = n
		} else {
			var j Join
			found := false
			for _, candidate := range q.Joins {
				if candidate.Left == t || candidate.Right == t {
					if candidate.Left == t {
						j = candidate
					} else {
						j = Join{Left: candidate.Right, Right: candidate.Left, LeftColumn: candidate.RightColumn, RightColumn: candidate.LeftColumn}
					}
					found = true
					break
				}
			}
			if !found {
				return nil, fmt.Errorf("no join predicate connects %s", t)
			}
			jj := j
			root = &Logical{Kind: "Join", Join: &jj, Children: []*Logical{root, n}}
		}
	}
	if len(q.Projection) > 0 {
		root = &Logical{Kind: "Project", Projection: q.Projection, Children: []*Logical{root}}
	}
	return root, nil
}

type Planner struct {
	Catalog    Catalog
	ScanCost   float64
	LookupCost float64
	JoinCost   float64
}

func New(c Catalog) Planner { return Planner{Catalog: c, ScanCost: 1, LookupCost: 2, JoinCost: 1} }
func (p Planner) Plan(sql string) (*Plan, error) {
	q, err := parseSQL(sql)
	if err != nil {
		return nil, err
	}
	if len(q.Tables) == 0 {
		return nil, fmt.Errorf("query has no tables")
	}
	return p.optimize(q)
}
func (p Planner) optimize(q Query) (*Plan, error) {
	scans := map[string]*Plan{}
	for _, name := range q.Tables {
		t, ok := p.Catalog.Table(name)
		if !ok {
			return nil, fmt.Errorf("unknown table %q", name)
		}
		if t.Rows < 0 {
			return nil, fmt.Errorf("table %q has negative row count", name)
		}
		rows := t.Rows
		reasons := []string{}
		cost := t.Rows * p.ScanCost
		kind := "SeqScan"
		for _, f := range q.Filters[name] {
			c, ok := t.Columns[strings.ToLower(f.Column)]
			if !ok {
				return nil, fmt.Errorf("unknown column %s.%s", name, f.Column)
			}
			sel := 1 / math.Max(1, c.Distinct)
			rows *= sel
			reasons = append(reasons, fmt.Sprintf("%s %s selectivity=1/%.0f", f.Column, f.Op, c.Distinct))
			if c.Indexed {
				icost := p.LookupCost + rows
				if icost < cost {
					cost = icost
					kind = "IndexLookup"
				}
			}
		}
		scans[name] = &Plan{Kind: kind, Name: name, Rows: rows, Cost: cost, Detail: strings.Join(reasons, "; ")}
	}
	// Dynamic programming over connected subsets yields deterministic minimum-cost left-deep join ordering.
	type state struct {
		mask  uint64
		plan  *Plan
		names []string
	}
	if len(q.Tables) > 20 {
		return nil, fmt.Errorf("at most 20 tables are supported")
	}
	best := map[uint64]state{}
	for i, n := range q.Tables {
		mask := uint64(1) << i
		best[mask] = state{mask, scans[n], []string{n}}
	}
	full := uint64(1)<<len(q.Tables) - 1
	for size := 1; size < len(q.Tables); size++ {
		masks := make([]uint64, 0, len(best))
		for m := range best {
			if bits(m) == size {
				masks = append(masks, m)
			}
		}
		sort.Slice(masks, func(i, j int) bool { return masks[i] < masks[j] })
		for _, m := range masks {
			st := best[m]
			for i, n := range q.Tables {
				bit := uint64(1) << i
				if m&bit != 0 {
					continue
				}
				var edge *Join
				for ji := range q.Joins {
					x := &q.Joins[ji]
					if (x.Left == n && contains(st.names, x.Right)) || (x.Right == n && contains(st.names, x.Left)) {
						edge = x
						break
					}
				}
				if edge == nil {
					continue
				}
				right := scans[n]
				leftrows := st.plan.Rows
				rt, _ := p.Catalog.Table(n)
				joinColumn := edge.RightColumn
				if edge.Left == n {
					joinColumn = edge.LeftColumn
				}
				column, exists := rt.Columns[strings.ToLower(joinColumn)]
				if !exists {
					return nil, fmt.Errorf("unknown join column %s.%s", n, joinColumn)
				}
				distinct := column.Distinct
				out := leftrows * right.Rows / math.Max(1, distinct)
				cost := st.plan.Cost + right.Cost + leftrows + right.Rows + out*p.JoinCost
				names := append(append([]string{}, st.names...), n)
				plan := &Plan{Kind: "HashJoin", Name: edge.Left + "." + edge.LeftColumn + " = " + edge.Right + "." + edge.RightColumn, Rows: out, Cost: cost, Detail: "lowest estimated cost among connected join orders", Children: []*Plan{st.plan, right}}
				nm := m | bit
				prev, ok := best[nm]
				if !ok || cost < prev.plan.Cost {
					best[nm] = state{nm, plan, names}
				}
			}
		}
	}
	st, ok := best[full]
	if !ok {
		return nil, fmt.Errorf("tables are not connected by equijoins")
	}
	root := st.plan
	if len(q.Projection) > 0 {
		root = &Plan{Kind: "Project", Name: strings.Join(q.Projection, ", "), Rows: root.Rows, Cost: root.Cost, Detail: "projection preserves estimated row count", Children: []*Plan{root}}
	}
	return root, nil
}
func bits(x uint64) int {
	n := 0
	for x > 0 {
		n += int(x & 1)
		x >>= 1
	}
	return n
}
func contains(xs []string, x string) bool {
	for _, v := range xs {
		if v == x {
			return true
		}
	}
	return false
}
