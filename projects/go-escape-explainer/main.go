package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"go/ast"
	"go/importer"
	"go/parser"
	"go/token"
	"go/types"
	"os"
	"path/filepath"
	"sort"
	"strings"
)

type Site struct {
	File      string  `json:"file"`
	Line      int     `json:"line"`
	Function  string  `json:"function"`
	Value     string  `json:"value"`
	Cause     string  `json:"cause"`
	Reason    string  `json:"reason"`
	Uncertain bool    `json:"uncertain"`
	Count     int64   `json:"count,omitempty"`
	Weighted  float64 `json:"weighted_allocations,omitempty"`
}

type FunctionSummary struct {
	Name               string   `json:"name"`
	EscapingParameters []string `json:"escaping_parameters,omitempty"`
	UnknownBoundary    bool     `json:"unknown_boundary,omitempty"`
}

type Report struct {
	Package    string            `json:"package"`
	Sites      []Site            `json:"sites"`
	Aggregates []Aggregate       `json:"aggregates"`
	Functions  []FunctionSummary `json:"functions"`
}

type Aggregate struct {
	Function       string `json:"function"`
	Cause          string `json:"cause"`
	Sites          int    `json:"sites"`
	UncertainSites int    `json:"uncertain_sites"`
}

type fnInfo struct {
	decl         *ast.FuncDecl
	name         string
	paramEscapes map[*types.Var]bool
	unknown      bool
}

func main() {
	mode := flag.String("mode", "analyze", "analyze or compare")
	jsonOut := flag.Bool("json", false, "write deterministic JSON")
	before := flag.String("before", "", "before report JSON for comparison")
	after := flag.String("after", "", "after report JSON for comparison")
	weightsPath := flag.String("weights", "", "JSON map of function names to workload counts")
	flag.Parse()
	var err error
	switch *mode {
	case "analyze":
		path := "."
		if flag.NArg() > 0 {
			path = flag.Arg(0)
		}
		var r Report
		r, err = Analyze(path)
		if err == nil {
			err = output(r, *jsonOut)
		}
	case "compare":
		if *before == "" || *after == "" {
			err = fmt.Errorf("compare requires -before and -after")
		} else {
			var b, a Report
			b, err = readReport(*before)
			if err == nil {
				a, err = readReport(*after)
			}
			weights := map[string]int64{}
			if err == nil && *weightsPath != "" {
				err = readWeights(*weightsPath, weights)
			}
			if err == nil {
				err = output(compare(b, a, weights), *jsonOut)
			}
		}
	default:
		err = fmt.Errorf("unknown mode %q", *mode)
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, "go-escape-explainer:", err)
		os.Exit(2)
	}
}

func Analyze(root string) (Report, error) {
	fset := token.NewFileSet()
	entries, err := os.ReadDir(root)
	if err != nil {
		return Report{}, err
	}
	files := make([]*ast.File, 0)
	for _, e := range entries {
		if e.IsDir() || !strings.HasSuffix(e.Name(), ".go") || strings.HasSuffix(e.Name(), "_test.go") {
			continue
		}
		f, err := parser.ParseFile(fset, filepath.Join(root, e.Name()), nil, parser.AllErrors)
		if err != nil {
			return Report{}, err
		}
		files = append(files, f)
	}
	if len(files) == 0 {
		return Report{}, fmt.Errorf("no Go source files in %s", root)
	}
	pkgName := files[0].Name.Name
	for _, f := range files {
		if f.Name.Name != pkgName {
			return Report{}, fmt.Errorf("multiple package names in %s", root)
		}
	}
	info := &types.Info{Types: map[ast.Expr]types.TypeAndValue{}, Defs: map[*ast.Ident]types.Object{}, Uses: map[*ast.Ident]types.Object{}, Selections: map[*ast.SelectorExpr]*types.Selection{}}
	conf := types.Config{Importer: importer.Default()}
	_, _ = conf.Check(pkgName, fset, files, info) // Partial type information is useful for malformed or dependency-limited packages.

	functions := map[*ast.FuncDecl]*fnInfo{}
	byName := map[string]*fnInfo{}
	for _, f := range files {
		for _, d := range f.Decls {
			if fn, ok := d.(*ast.FuncDecl); ok && fn.Body != nil {
				name := fn.Name.Name
				if fn.Recv != nil {
					name = receiverName(fn) + "." + name
				}
				fi := &fnInfo{decl: fn, name: name, paramEscapes: map[*types.Var]bool{}}
				functions[fn] = fi
				byName[fn.Name.Name] = fi
			}
		}
	}
	// Summaries are propagated to a fixed point so wrappers around package-local calls
	// inherit parameter escape behavior independent of source file order.
	for pass := 0; pass <= len(functions); pass++ {
		changed := false
		for _, fi := range functions {
			if summarize(fi, info, byName) {
				changed = true
			}
		}
		if !changed {
			break
		}
	}

	r := Report{Package: pkgName}
	for _, fi := range functions {
		fs := FunctionSummary{Name: fi.name, UnknownBoundary: fi.unknown}
		for v := range fi.paramEscapes {
			fs.EscapingParameters = append(fs.EscapingParameters, v.Name())
		}
		sort.Strings(fs.EscapingParameters)
		r.Functions = append(r.Functions, fs)
		r.Sites = append(r.Sites, collectSites(fi, fset, info, byName)...)
	}
	aggregates := map[string]*Aggregate{}
	for _, site := range r.Sites {
		key := site.Function + "\x00" + site.Cause
		a := aggregates[key]
		if a == nil {
			a = &Aggregate{Function: site.Function, Cause: site.Cause}
			aggregates[key] = a
		}
		a.Sites++
		if site.Uncertain {
			a.UncertainSites++
		}
	}
	for _, a := range aggregates {
		r.Aggregates = append(r.Aggregates, *a)
	}
	sort.Slice(r.Aggregates, func(i, j int) bool {
		if r.Aggregates[i].Function != r.Aggregates[j].Function {
			return r.Aggregates[i].Function < r.Aggregates[j].Function
		}
		return r.Aggregates[i].Cause < r.Aggregates[j].Cause
	})
	sort.Slice(r.Functions, func(i, j int) bool { return r.Functions[i].Name < r.Functions[j].Name })
	sort.Slice(r.Sites, func(i, j int) bool {
		a, b := r.Sites[i], r.Sites[j]
		if a.File != b.File {
			return a.File < b.File
		}
		if a.Line != b.Line {
			return a.Line < b.Line
		}
		if a.Function != b.Function {
			return a.Function < b.Function
		}
		if a.Value != b.Value {
			return a.Value < b.Value
		}
		return a.Cause < b.Cause
	})
	return r, nil
}

func receiverName(fn *ast.FuncDecl) string {
	if fn.Recv == nil || len(fn.Recv.List) == 0 {
		return ""
	}
	return exprName(fn.Recv.List[0].Type)
}
func exprName(e ast.Expr) string {
	switch x := e.(type) {
	case *ast.Ident:
		return x.Name
	case *ast.StarExpr:
		return "*" + exprName(x.X)
	case *ast.SelectorExpr:
		return exprName(x.X) + "." + x.Sel.Name
	case *ast.IndexExpr:
		return exprName(x.X)
	default:
		return "receiver"
	}
}

func summarize(fi *fnInfo, info *types.Info, funcs map[string]*fnInfo) bool {
	changed := false
	params := map[*types.Var]bool{}
	if fi.decl.Type.Params != nil {
		for _, field := range fi.decl.Type.Params.List {
			for _, id := range field.Names {
				if v, ok := info.Defs[id].(*types.Var); ok {
					params[v] = true
				}
			}
		}
	}
	mark := func(v *types.Var) {
		if v != nil && params[v] && !fi.paramEscapes[v] {
			fi.paramEscapes[v] = true
			changed = true
		}
	}
	ast.Inspect(fi.decl.Body, func(n ast.Node) bool {
		switch x := n.(type) {
		case *ast.ReturnStmt:
			for _, e := range x.Results {
				ast.Inspect(e, func(n ast.Node) bool {
					if id, ok := n.(*ast.Ident); ok {
						if v, ok := info.Uses[id].(*types.Var); ok {
							mark(v)
						}
					}
					return true
				})
			}
		case *ast.CallExpr:
			if id, ok := x.Fun.(*ast.Ident); ok {
				if target := funcs[id.Name]; target != nil {
					for i, arg := range x.Args {
						if i < len(target.decl.Type.Params.List) && paramAt(target, i, info) {
							ast.Inspect(arg, func(n ast.Node) bool {
								if ident, ok := n.(*ast.Ident); ok {
									if v, ok := info.Uses[ident].(*types.Var); ok {
										mark(v)
									}
								}
								return true
							})
						}
					}
					return true
				}
			}
			// Unknown calls may retain pointers, interfaces, or addressable values.
			for _, arg := range x.Args {
				if containsRisk(arg, info) && !fi.unknown {
					fi.unknown = true
					changed = true
				}
			}
		case *ast.UnaryExpr:
			if x.Op.String() == "&" {
				ast.Inspect(x.X, func(n ast.Node) bool {
					if id, ok := n.(*ast.Ident); ok {
						if v, ok := info.Uses[id].(*types.Var); ok {
							mark(v)
						}
					}
					return true
				})
			}
		}
		return true
	})
	return changed
}
func paramAt(fi *fnInfo, idx int, info *types.Info) bool {
	n := 0
	for _, field := range fi.decl.Type.Params.List {
		for _, id := range field.Names {
			if n == idx {
				v, _ := info.Defs[id].(*types.Var)
				return fi.paramEscapes[v]
			}
			n++
		}
	}
	return false
}

func containsRisk(e ast.Expr, info *types.Info) bool {
	risk := false
	ast.Inspect(e, func(n ast.Node) bool {
		switch x := n.(type) {
		case *ast.UnaryExpr:
			if x.Op.String() == "&" {
				risk = true
			}
		case *ast.FuncLit:
			risk = true
		}
		if tv, ok := info.Types[e]; ok && tv.Type != nil {
			if _, yes := tv.Type.Underlying().(*types.Interface); yes {
				risk = true
			}
		}
		return !risk
	})
	return risk
}

func collectSites(fi *fnInfo, fset *token.FileSet, info *types.Info, funcs map[string]*fnInfo) []Site {
	out := []Site{}
	add := func(n ast.Node, value, cause, reason string, uncertain bool) {
		p := fset.Position(n.Pos())
		out = append(out, Site{File: filepath.Base(p.Filename), Line: p.Line, Function: fi.name, Value: value, Cause: cause, Reason: reason, Uncertain: uncertain})
	}
	returned := map[ast.Expr]bool{}
	ast.Inspect(fi.decl.Body, func(n ast.Node) bool {
		r, ok := n.(*ast.ReturnStmt)
		if ok {
			for resultIndex, e := range r.Results {
				returned[e] = true
				if id, ok := e.(*ast.Ident); ok {
					ast.Inspect(fi.decl.Body, func(candidate ast.Node) bool {
						assign, ok := candidate.(*ast.AssignStmt)
						if !ok {
							return true
						}
						for i, lhs := range assign.Lhs {
							left, ok := lhs.(*ast.Ident)
							if !ok || left.Name != id.Name || i >= len(assign.Rhs) {
								continue
							}
							if address, ok := assign.Rhs[i].(*ast.UnaryExpr); ok && address.Op.String() == "&" {
								add(address, exprName(address.X), "returned_address", "address stored in a local is returned", false)
							}
						}
						return true
					})
				}
				if resultUsesInterface(fi.decl, resultIndex, info) && expressionIsConcrete(e, info) {
					add(e, exprName(e), "interface_conversion", "concrete value is returned through an interface", true)
				} else if call, ok := e.(*ast.CallExpr); ok && info.Types[call.Fun].IsType() {
					if tv, ok := info.Types[call]; ok && tv.Type != nil {
						if _, isInterface := tv.Type.Underlying().(*types.Interface); isInterface {
							add(e, exprName(e), "interface_conversion", "concrete value is returned through an interface", true)
						}
					}
				}
				if call, ok := e.(*ast.CallExpr); ok {
					if id, ok := call.Fun.(*ast.Ident); ok && (id.Name == "new" || id.Name == "make") {
						add(call, exprName(call), "returned_allocation", "explicit allocation is returned from the function", false)
					}
				}
				ast.Inspect(e, func(sub ast.Node) bool {
					if u, ok := sub.(*ast.UnaryExpr); ok && u.Op.String() == "&" {
						add(u, exprName(u.X), "returned_address", "address of local value is returned", false)
					}
					if lit, ok := sub.(*ast.FuncLit); ok {
						captures := map[string]bool{}
						ast.Inspect(lit.Body, func(c ast.Node) bool {
							id, ok := c.(*ast.Ident)
							if ok {
								if v, ok := info.Uses[id].(*types.Var); ok && v.Pos() < lit.Pos() {
									captures[id.Name] = true
								}
							}
							return true
						})
						for name := range captures {
							add(lit, name, "closure_capture", "returned closure retains captured variable", false)
						}
					}
					return true
				})
			}
		}
		return true
	})
	ast.Inspect(fi.decl.Body, func(n ast.Node) bool {
		switch x := n.(type) {
		case *ast.CallExpr:
			name := ""
			if id, ok := x.Fun.(*ast.Ident); ok {
				name = id.Name
			}
			if sel, ok := x.Fun.(*ast.SelectorExpr); ok && (sel.Sel.Name == "ValueOf" || sel.Sel.Name == "NewAt") {
				add(x, exprName(x), "reflection", "reflection can obscure value flow", true)
			}
			for _, arg := range x.Args {
				if funcs[name] == nil && containsRisk(arg, info) {
					add(arg, exprName(arg), "unknown_call", "argument crosses an unresolved call boundary", true)
				}
			}
		case *ast.UnaryExpr:
			if x.Op.String() == "&" && !isInsideReturn(x, returned, fi.decl.Body) && addressEscapesViaAssignment(x, fi.decl.Body, info) {
				add(x, exprName(x.X), "stored_address", "address is assigned to a value that may outlive this function", true)
			}
		}
		return true
	})
	// Unsafe use is always surfaced as uncertainty, even where the precise value is unknown.
	ast.Inspect(fi.decl.Body, func(n ast.Node) bool {
		if x, ok := n.(*ast.SelectorExpr); ok && exprName(x.X) == "unsafe" {
			add(x, exprName(x), "unsafe", "unsafe operations can invalidate source-level pointer-flow assumptions", true)
		}
		return true
	})
	return out
}

func resultUsesInterface(fn *ast.FuncDecl, resultIndex int, info *types.Info) bool {
	index := 0
	for _, field := range fn.Type.Results.List {
		count := len(field.Names)
		if count == 0 {
			count = 1
		}
		if resultIndex >= index && resultIndex < index+count {
			tv, ok := info.Types[field.Type]
			if !ok || tv.Type == nil {
				return false
			}
			_, yes := tv.Type.Underlying().(*types.Interface)
			return yes
		}
		index += count
	}
	return false
}

func expressionIsConcrete(expr ast.Expr, info *types.Info) bool {
	tv, ok := info.Types[expr]
	if !ok || tv.Type == nil {
		return true
	}
	_, isInterface := tv.Type.Underlying().(*types.Interface)
	return !isInterface
}
func isInsideReturn(n ast.Node, returns map[ast.Expr]bool, body *ast.BlockStmt) bool {
	inside := false
	ast.Inspect(body, func(x ast.Node) bool {
		if r, ok := x.(*ast.ReturnStmt); ok {
			for _, e := range r.Results {
				if n.Pos() >= e.Pos() && n.End() <= e.End() {
					inside = true
				}
			}
		}
		return true
	})
	return inside
}
func addressEscapesViaAssignment(n ast.Node, body *ast.BlockStmt, info *types.Info) bool {
	escapes := false
	ast.Inspect(body, func(x ast.Node) bool {
		switch a := x.(type) {
		case *ast.AssignStmt:
			for _, rhs := range a.Rhs {
				if n.Pos() >= rhs.Pos() && n.End() <= rhs.End() {
					for _, lhs := range a.Lhs {
						switch target := lhs.(type) {
						case *ast.Ident:
							if obj, ok := info.Uses[target].(*types.Var); ok && obj.Parent() == obj.Pkg().Scope() {
								escapes = true
							}
						case *ast.SelectorExpr, *ast.IndexExpr:
							escapes = true
						}
					}
				}
			}
		case *ast.SendStmt:
			if n.Pos() >= a.Value.Pos() && n.End() <= a.Value.End() {
				escapes = true
			}
		}
		return true
	})
	return escapes
}

type Comparison struct {
	BeforePackage string   `json:"before_package"`
	AfterPackage  string   `json:"after_package"`
	Changes       []Change `json:"changes"`
	Totals        Totals   `json:"totals"`
}
type Change struct {
	Status          string  `json:"status"`
	BeforeCause     string  `json:"before_cause,omitempty"`
	Site            Site    `json:"site"`
	EstimatedBefore float64 `json:"estimated_before,omitempty"`
	EstimatedAfter  float64 `json:"estimated_after,omitempty"`
}
type Totals struct {
	Added           int     `json:"added"`
	Removed         int     `json:"removed"`
	Changed         int     `json:"changed"`
	EstimatedBefore float64 `json:"estimated_before"`
	EstimatedAfter  float64 `json:"estimated_after"`
}

func compare(b, a Report, w map[string]int64) Comparison {
	key := func(s Site) string {
		return fmt.Sprintf("%s:%d:%s:%s", s.File, s.Line, s.Function, s.Value)
	}
	bm, am := map[string]Site{}, map[string]Site{}
	for _, s := range b.Sites {
		bm[key(s)] = s
	}
	for _, s := range a.Sites {
		am[key(s)] = s
	}
	c := Comparison{BeforePackage: b.Package, AfterPackage: a.Package}
	keys := map[string]bool{}
	for k := range bm {
		keys[k] = true
	}
	for k := range am {
		keys[k] = true
	}
	order := make([]string, 0, len(keys))
	for k := range keys {
		order = append(order, k)
	}
	sort.Strings(order)
	for _, k := range order {
		old, had := bm[k]
		now, has := am[k]
		if had && has && old.Cause == now.Cause {
			continue
		}
		s := now
		status := "added"
		if had && has {
			status = "changed"
		} else if had {
			status = "removed"
			s = old
		}
		count, weighted := w[s.Function]
		weight := float64(count)
		if !weighted {
			weight = 1
		}
		beforeCount, afterCount := float64(0), float64(0)
		if had {
			beforeCount = weight
		}
		if has {
			afterCount = weight
		}
		s.Count = int64(weight)
		s.Weighted = afterCount - beforeCount
		beforeCause := ""
		if had && old.Cause != s.Cause {
			beforeCause = old.Cause
		}
		c.Changes = append(c.Changes, Change{Status: status, BeforeCause: beforeCause, Site: s, EstimatedBefore: beforeCount, EstimatedAfter: afterCount})
		if status == "added" {
			c.Totals.Added++
		} else if status == "removed" {
			c.Totals.Removed++
		} else {
			c.Totals.Changed++
		}
		c.Totals.EstimatedBefore += beforeCount
		c.Totals.EstimatedAfter += afterCount
	}
	return c
}
func output(v any, asJSON bool) error {
	if asJSON {
		e := json.NewEncoder(os.Stdout)
		e.SetIndent("", "  ")
		return e.Encode(v)
	}
	switch x := v.(type) {
	case Report:
		fmt.Printf("Package %s\n", x.Package)
		for _, s := range x.Sites {
			unc := ""
			if s.Uncertain {
				unc = " [uncertain]"
			}
			fmt.Printf("%s:%d %s %s: %s%s\n", s.File, s.Line, s.Function, s.Value, s.Reason, unc)
		}
	case Comparison:
		fmt.Printf("Comparison %s -> %s\n", x.BeforePackage, x.AfterPackage)
		for _, c := range x.Changes {
			fmt.Printf("%s %s:%d %s (%s)\n", c.Status, c.Site.File, c.Site.Line, c.Site.Function, c.Site.Cause)
		}
		fmt.Printf("estimated weighted allocations %.0f -> %.0f\n", x.Totals.EstimatedBefore, x.Totals.EstimatedAfter)
	}
	return nil
}
func readReport(path string) (Report, error) {
	b, e := os.ReadFile(path)
	if e != nil {
		return Report{}, e
	}
	var r Report
	e = json.Unmarshal(b, &r)
	return r, e
}
func readWeights(path string, w map[string]int64) error {
	b, e := os.ReadFile(path)
	if e != nil {
		return e
	}
	return json.Unmarshal(b, &w)
}
