package inspector

import (
	"bufio"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"
)

const maxFileSize = 1 << 20

type FieldErrorKind string

const (
	Absent      FieldErrorKind = "absent"
	Malformed   FieldErrorKind = "malformed"
	Unsupported FieldErrorKind = "unsupported"
)

type FieldError struct {
	Path, Field string
	Kind        FieldErrorKind
	Err         error
}

func (e *FieldError) Error() string {
	return fmt.Sprintf("%s: %s field %s: %v", e.Path, e.Kind, e.Field, e.Err)
}
func (e *FieldError) Unwrap() error { return e.Err }

type CPU struct {
	QuotaMicros         *int64   `json:"quota_micros"`
	PeriodMicros        *uint64  `json:"period_micros"`
	EffectiveCores      *float64 `json:"effective_cores"`
	UsageUsec           *uint64  `json:"usage_usec,omitempty"`
	ThrottledUsec       *uint64  `json:"throttled_usec,omitempty"`
	ThrottledPeriods    *uint64  `json:"throttled_periods,omitempty"`
	NRPeriods           *uint64  `json:"nr_periods,omitempty"`
	ThrottlingDeltaUsec *uint64  `json:"throttling_delta_usec,omitempty"`
}
type Memory struct {
	Max      *uint64           `json:"max_bytes"`
	Current  *uint64           `json:"current_bytes,omitempty"`
	Events   map[string]uint64 `json:"events,omitempty"`
	Pressure *Pressure         `json:"pressure,omitempty"`
}
type IODevice struct {
	Major  uint64 `json:"major"`
	Minor  uint64 `json:"minor"`
	RBytes uint64 `json:"rbytes"`
	WBytes uint64 `json:"wbytes"`
	RIOs   uint64 `json:"rios"`
	WIOs   uint64 `json:"wios"`
}
type Pressure struct {
	SomeAvg10 string `json:"some_avg10,omitempty"`
	SomeTotal uint64 `json:"some_total_usec,omitempty"`
	FullAvg10 string `json:"full_avg10,omitempty"`
	FullTotal uint64 `json:"full_total_usec,omitempty"`
}
type Scope struct {
	Path   string     `json:"path"`
	CPU    CPU        `json:"cpu"`
	Memory Memory     `json:"memory"`
	IO     []IODevice `json:"io,omitempty"`
}
type Snapshot struct {
	Version  int      `json:"version"`
	Cgroup   string   `json:"cgroup"`
	Scopes   []Scope  `json:"scopes"`
	Warnings []string `json:"warnings,omitempty"`
}

func readBounded(path string) (string, error) {
	f, e := os.Open(path)
	if e != nil {
		return "", e
	}
	defer f.Close()
	b, e := io.ReadAll(io.LimitReader(f, maxFileSize+1))
	if e != nil {
		return "", e
	}
	if len(b) > maxFileSize {
		return "", fmt.Errorf("file exceeds %d bytes", maxFileSize)
	}
	return string(b), nil
}
func readOptional(path, field string) (string, error) {
	s, e := readBounded(path)
	if e != nil {
		k := Malformed
		if errors.Is(e, os.ErrNotExist) {
			k = Absent
		}
		return "", &FieldError{Path: path, Field: field, Kind: k, Err: e}
	}
	return strings.TrimSpace(s), nil
}
func parseLimit(path, field string, unlimited string) (*uint64, error) {
	s, e := readOptional(path, field)
	if e != nil {
		return nil, e
	}
	if s == unlimited {
		return nil, nil
	}
	n, e := strconv.ParseUint(s, 10, 64)
	if e != nil {
		return nil, &FieldError{Path: path, Field: field, Kind: Malformed, Err: e}
	}
	return &n, nil
}
func parseCPU(path string) (CPU, error) {
	var c CPU
	s, e := readOptional(filepath.Join(path, "cpu.max"), "cpu.max")
	if e != nil {
		return c, e
	}
	f := strings.Fields(s)
	if len(f) != 2 {
		return c, &FieldError{Path: path, Field: "cpu.max", Kind: Malformed, Err: fmt.Errorf("expected quota and period")}
	}
	if f[0] != "max" {
		n, err := strconv.ParseInt(f[0], 10, 64)
		if err != nil || n < 0 {
			return c, &FieldError{Path: path, Field: "cpu.max", Kind: Malformed, Err: fmt.Errorf("invalid quota")}
		}
		c.QuotaMicros = &n
	}
	p, err := strconv.ParseUint(f[1], 10, 64)
	if err != nil || p == 0 {
		return c, &FieldError{Path: path, Field: "cpu.max", Kind: Malformed, Err: fmt.Errorf("invalid period")}
	}
	c.PeriodMicros = &p
	if c.QuotaMicros != nil {
		x := float64(*c.QuotaMicros) / float64(p)
		c.EffectiveCores = &x
	}
	return c, nil
}
func parseKV(path, name string) (map[string]uint64, error) {
	s, e := readOptional(filepath.Join(path, name), name)
	if e != nil {
		return nil, e
	}
	out := map[string]uint64{}
	sc := bufio.NewScanner(strings.NewReader(s))
	for sc.Scan() {
		f := strings.Fields(sc.Text())
		if len(f) != 2 {
			return nil, &FieldError{Path: path, Field: name, Kind: Malformed, Err: fmt.Errorf("invalid row")}
		}
		n, err := strconv.ParseUint(f[1], 10, 64)
		if err != nil {
			return nil, &FieldError{Path: path, Field: name, Kind: Malformed, Err: err}
		}
		out[f[0]] = n
	}
	return out, sc.Err()
}
func parsePressure(path string) *Pressure {
	s, e := readBounded(filepath.Join(path, "memory.pressure"))
	if e != nil {
		return nil
	}
	var p Pressure
	for _, line := range strings.Split(s, "\n") {
		f := strings.Fields(line)
		if len(f) < 2 {
			continue
		}
		vals := map[string]string{}
		for _, x := range f[1:] {
			pair := strings.SplitN(x, "=", 2)
			if len(pair) == 2 {
				vals[pair[0]] = pair[1]
			}
		}
		if f[0] == "some" {
			p.SomeAvg10 = vals["avg10"]
			p.SomeTotal, _ = strconv.ParseUint(vals["total"], 10, 64)
		} else if f[0] == "full" {
			p.FullAvg10 = vals["avg10"]
			p.FullTotal, _ = strconv.ParseUint(vals["total"], 10, 64)
		}
	}
	return &p
}
func parseIO(path string) ([]IODevice, error) {
	s, e := readOptional(filepath.Join(path, "io.stat"), "io.stat")
	if e != nil {
		return nil, e
	}
	var out []IODevice
	for _, line := range strings.Split(s, "\n") {
		f := strings.Fields(line)
		if len(f) == 0 {
			continue
		}
		ids := strings.Split(f[0], ":")
		if len(ids) != 2 {
			return nil, &FieldError{Path: path, Field: "io.stat", Kind: Malformed, Err: fmt.Errorf("invalid device")}
		}
		a, ea := strconv.ParseUint(ids[0], 10, 32)
		b, eb := strconv.ParseUint(ids[1], 10, 32)
		if ea != nil || eb != nil {
			return nil, &FieldError{Path: path, Field: "io.stat", Kind: Malformed, Err: fmt.Errorf("invalid device")}
		}
		d := IODevice{Major: a, Minor: b}
		for _, kv := range f[1:] {
			p := strings.SplitN(kv, "=", 2)
			if len(p) != 2 {
				continue
			}
			n, err := strconv.ParseUint(p[1], 10, 64)
			if err != nil {
				continue
			}
			switch p[0] {
			case "rbytes":
				d.RBytes = n
			case "wbytes":
				d.WBytes = n
			case "rios":
				d.RIOs = n
			case "wios":
				d.WIOs = n
			}
		}
		out = append(out, d)
	}
	return out, nil
}

func inspectScope(path string) Scope {
	s := Scope{Path: path}
	if v, e := parseCPU(path); e == nil {
		s.CPU = v
	}
	if v, e := parseLimit(filepath.Join(path, "memory.max"), "memory.max", "max"); e == nil {
		s.Memory.Max = v
	}
	if v, e := parseLimit(filepath.Join(path, "memory.current"), "memory.current", ""); e == nil {
		s.Memory.Current = v
	}
	if v, e := parseKV(path, "memory.events"); e == nil {
		s.Memory.Events = v
	}
	s.Memory.Pressure = parsePressure(path)
	s.IO, _ = parseIO(path)
	if v, e := parseKV(path, "cpu.stat"); e == nil {
		set(&s.CPU.UsageUsec, v["usage_usec"])
		set(&s.CPU.ThrottledUsec, v["throttled_usec"])
		set(&s.CPU.ThrottledPeriods, v["throttled_periods"])
		set(&s.CPU.NRPeriods, v["nr_periods"])
	}
	return s
}
func set(dst **uint64, v uint64) { x := v; *dst = &x }
func Discover(root, procCgroup string) (Snapshot, error) {
	p := strings.TrimSpace(procCgroup)
	if p == "" {
		b, e := os.ReadFile(filepath.Join(root, "proc/self/cgroup"))
		if e != nil {
			return Snapshot{}, e
		}
		p = string(b)
	}
	var cg string
	for _, line := range strings.Split(p, "\n") {
		f := strings.SplitN(line, ":", 3)
		if len(f) == 3 && f[0] == "0" && f[1] == "" {
			cg = f[2]
			break
		}
	}
	if cg == "" {
		return Snapshot{}, fmt.Errorf("unified cgroup entry not found")
	}
	if !filepath.IsAbs(cg) {
		return Snapshot{}, fmt.Errorf("invalid cgroup path")
	}
	base := filepath.Join(root, "sys/fs/cgroup")
	target := filepath.Join(base, filepath.Clean(cg))
	rel, e := filepath.Rel(base, target)
	if e != nil || rel == ".." || strings.HasPrefix(rel, ".."+string(os.PathSeparator)) {
		return Snapshot{}, fmt.Errorf("cgroup path escapes root")
	}
	var scopes []Scope
	for dir := target; ; dir = filepath.Dir(dir) {
		if _, e := os.Stat(dir); e == nil {
			scopes = append(scopes, inspectScope(dir))
		}
		if dir == base || dir == filepath.Dir(dir) {
			break
		}
	}
	if len(scopes) == 0 {
		return Snapshot{}, fmt.Errorf("cgroup scope not found")
	} // reverse root-to-leaf
	for i, j := 0, len(scopes)-1; i < j; i, j = i+1, j-1 {
		scopes[i], scopes[j] = scopes[j], scopes[i]
	}
	var quota *float64
	var mem *uint64
	for _, s := range scopes {
		if s.CPU.EffectiveCores != nil && (quota == nil || *s.CPU.EffectiveCores < *quota) {
			v := *s.CPU.EffectiveCores
			quota = &v
		}
		if s.Memory.Max != nil && (mem == nil || *s.Memory.Max < *mem) {
			v := *s.Memory.Max
			mem = &v
		}
	}
	leaf := &scopes[len(scopes)-1]
	leaf.CPU.EffectiveCores = quota
	leaf.Memory.Max = mem
	return Snapshot{Version: 1, Cgroup: cg, Scopes: scopes}, nil
}

// Sample takes two snapshots separated by interval and adds the leaf CPU
// throttling counter delta when both readings are available.
func Sample(root, procCgroup string, interval time.Duration) (Snapshot, error) {
	before, err := Discover(root, procCgroup)
	if err != nil {
		return Snapshot{}, err
	}
	if interval > 0 {
		time.Sleep(interval)
	}
	after, err := Discover(root, procCgroup)
	if err != nil {
		return Snapshot{}, err
	}
	if len(before.Scopes) != 0 && len(after.Scopes) != 0 {
		b := before.Scopes[len(before.Scopes)-1].CPU.ThrottledUsec
		a := after.Scopes[len(after.Scopes)-1].CPU.ThrottledUsec
		if b != nil && a != nil && *a >= *b {
			delta := *a - *b
			after.Scopes[len(after.Scopes)-1].CPU.ThrottlingDeltaUsec = &delta
		}
	}
	return after, nil
}
