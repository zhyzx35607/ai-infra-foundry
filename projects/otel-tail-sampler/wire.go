package sampler

import (
	"encoding/binary"
	"errors"
)

// Minimal protobuf wire helpers for the OTLP/HTTP trace messages used here.
var errWire = errors.New("malformed protobuf message")

type field struct {
	num, typ int
	b        []byte
	v        uint64
}

func fields(b []byte, fn func(field) error) error {
	for len(b) > 0 {
		key, n := binary.Uvarint(b)
		if n <= 0 {
			return errWire
		}
		b = b[n:]
		f := field{num: int(key >> 3), typ: int(key & 7)}
		if f.num == 0 {
			return errWire
		}
		switch f.typ {
		case 0:
			v, n := binary.Uvarint(b)
			if n <= 0 {
				return errWire
			}
			f.v = v
			b = b[n:]
		case 1:
			if len(b) < 8 {
				return errWire
			}
			f.b = b[:8]
			b = b[8:]
		case 2:
			l, n := binary.Uvarint(b)
			if n <= 0 || l > uint64(len(b)-n) {
				return errWire
			}
			b = b[n:]
			f.b = b[:int(l)]
			b = b[int(l):]
		case 5:
			if len(b) < 4 {
				return errWire
			}
			f.b = b[:4]
			b = b[4:]
		default:
			return errWire
		}
		if err := fn(f); err != nil {
			return err
		}
	}
	return nil
}
func uvar(v uint64) []byte { var b [10]byte; n := binary.PutUvarint(b[:], v); return b[:n] }
func bytesField(n int, b []byte) []byte {
	out := uvar(uint64(n<<3 | 2))
	out = append(out, uvar(uint64(len(b)))...)
	return append(out, b...)
}
func varField(n int, v uint64) []byte { out := uvar(uint64(n << 3)); return append(out, uvar(v)...) }

type span struct {
	wire                        []byte
	resourcePrefix, scopePrefix []byte
	resourceRaw, scopeRaw       []byte
	traceID                     [16]byte
	spanID                      [8]byte
	parentID                    [8]byte
	start, end                  uint64
	status                      uint64
	attrs                       map[string]string
	resourceFields, scopeFields []byte
}

func parseSpan(b []byte) (span, error) {
	s := span{attrs: map[string]string{}}
	err := fields(b, func(f field) error {
		switch f.num {
		case 1:
			if f.typ != 2 || len(f.b) != 16 {
				return errWire
			}
			copy(s.traceID[:], f.b)
		case 2:
			if f.typ != 2 || len(f.b) != 8 {
				return errWire
			}
			copy(s.spanID[:], f.b)
		case 4:
			if f.typ != 2 || len(f.b) != 8 {
				return errWire
			}
			copy(s.parentID[:], f.b)
		case 7:
			if f.typ != 1 || len(f.b) != 8 {
				return errWire
			}
			s.start = binary.BigEndian.Uint64(f.b)
		case 8:
			if f.typ != 1 || len(f.b) != 8 {
				return errWire
			}
			s.end = binary.BigEndian.Uint64(f.b)
		case 9:
			if f.typ != 2 {
				return errWire
			}
			k, v, e := parseKV(f.b)
			if e != nil {
				return e
			}
			s.attrs[k] = v
		case 15:
			if f.typ != 2 {
				return errWire
			}
			e := fields(f.b, func(x field) error {
				if x.num == 3 && x.typ == 0 {
					s.status = x.v
				}
				return nil
			})
			return e
		}
		return nil
	})
	s.wire = append([]byte(nil), b...)
	return s, err
}
func parseKV(b []byte) (string, string, error) {
	var key, val string
	e := fields(b, func(f field) error {
		if f.num == 1 && f.typ == 2 {
			key = string(f.b)
		}
		if f.num == 2 && f.typ == 2 {
			e := fields(f.b, func(x field) error {
				if x.typ == 2 {
					if len(x.b) > 0 && x.b[0] == 0x0a {
						var inner string
						_ = fields(x.b, func(y field) error {
							if y.num == 1 && y.typ == 2 {
								inner = string(y.b)
							}
							return nil
						})
						val = inner
					} else {
						val = string(x.b)
					}
				}
				if x.typ == 0 {
					val = string(uvar(x.v))
				}
				return nil
			})
			return e
		}
		return nil
	})
	return key, val, e
}

type resourceSpans struct {
	prefix, suffix []byte
	scopes         []scopeSpans
}
type scopeSpans struct {
	prefix, suffix []byte
	spans          [][]byte
	raw            []byte
}

func parseRequest(b []byte) ([]resourceSpans, []span, error) {
	var rs []resourceSpans
	var all []span
	err := fields(b, func(f field) error {
		if f.num != 1 || f.typ != 2 {
			return nil
		}
		r, e := parseResource(f.b)
		if e != nil {
			return e
		}
		rs = append(rs, r)
		for _, ss := range r.scopes {
			for _, raw := range ss.spans {
				sp, e := parseSpan(raw)
				if e != nil {
					return e
				}
				sp.resourceFields = append([]byte(nil), r.prefix...)
				sp.scopeFields = append([]byte(nil), ss.prefix...)
				all = append(all, sp)
			}
		}
		return nil
	})
	return rs, all, err
}
func parseResource(b []byte) (resourceSpans, error) {
	r := resourceSpans{}
	err := fields(b, func(f field) error {
		if f.num == 2 && f.typ == 2 {
			ss, e := parseScope(f.b)
			if e != nil {
				return e
			}
			r.scopes = append(r.scopes, ss)
			return nil
		}
		if f.num == 1 && f.typ == 2 {
			r.prefix = append(r.prefix, rawField(f)...)
			return nil
		}
		r.suffix = append(r.suffix, rawField(f)...)
		return nil
	})
	return r, err
}
func parseScope(b []byte) (scopeSpans, error) {
	s := scopeSpans{}
	err := fields(b, func(f field) error {
		if f.num == 2 && f.typ == 2 {
			s.spans = append(s.spans, append([]byte(nil), f.b...))
			return nil
		}
		if f.num == 1 && f.typ == 2 {
			s.prefix = append(s.prefix, rawField(f)...)
			return nil
		}
		s.suffix = append(s.suffix, rawField(f)...)
		return nil
	})
	return s, err
}

// Unknown ancillary fields are preserved in their original semantic wire form where possible.
func rawField(f field) []byte {
	var b []byte
	b = append(b, uvar(uint64(f.num<<3|f.typ))...)
	switch f.typ {
	case 0:
		b = append(b, uvar(f.v)...)
	case 1, 2, 5:
		if f.typ == 2 {
			b = append(b, uvar(uint64(len(f.b)))...)
		}
		b = append(b, f.b...)
	}
	return b
}
func encodeRequest(rs []resourceSpans, keep map[[16]byte]bool) []byte {
	var out []byte
	for _, r := range rs {
		var rb []byte
		rb = append(rb, r.prefix...)
		for _, ss := range r.scopes {
			var sb []byte
			sb = append(sb, ss.prefix...)
			for _, raw := range ss.spans {
				s, e := parseSpan(raw)
				if e == nil && keep[s.traceID] {
					sb = append(sb, bytesField(2, raw)...)
				}
			}
			sb = append(sb, ss.suffix...)
			if len(sb) > 0 {
				rb = append(rb, bytesField(2, sb)...)
			}
		}
		rb = append(rb, r.suffix...)
		if len(rb) > 0 {
			out = append(out, bytesField(1, rb)...)
		}
	}
	return out
}
