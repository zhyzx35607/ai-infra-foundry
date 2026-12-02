package main

import "encoding/binary"

func uv(v uint64) []byte { var b [10]byte; n := binary.PutUvarint(b[:], v); return b[:n] }
func fld(n int, b []byte) []byte {
	o := uv(uint64(n<<3 | 2))
	o = append(o, uv(uint64(len(b)))...)
	return append(o, b...)
}
func makeSpan(trace, span int, status uint64) []byte {
	id := make([]byte, 16)
	id[12] = byte(trace >> 24)
	id[13] = byte(trace >> 16)
	id[14] = byte(trace >> 8)
	id[15] = byte(trace)
	sid := make([]byte, 8)
	sid[4] = byte(span >> 24)
	sid[5] = byte(span >> 16)
	sid[6] = byte(span >> 8)
	sid[7] = byte(span)
	b := fld(1, id)
	b = append(b, fld(2, sid)...)
	st := append(uv(24), uv(status)...)
	b = append(b, fld(15, st)...)
	return b
}
func makeReq(spans ...[]byte) []byte {
	scope := []byte{}
	for _, s := range spans {
		scope = append(scope, fld(2, s)...)
	}
	return fld(1, fld(2, scope))
}
