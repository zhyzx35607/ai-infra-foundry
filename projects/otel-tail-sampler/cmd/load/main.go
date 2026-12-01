package main

import (
	"bytes"
	"encoding/binary"
	"flag"
	"fmt"
	"io"
	"net/http"
	"sync"
	"sync/atomic"
	"time"
)

func uv(v uint64) []byte { var b [10]byte; n := binary.PutUvarint(b[:], v); return b[:n] }
func f(n int, b []byte) []byte {
	o := uv(uint64(n<<3 | 2))
	o = append(o, uv(uint64(len(b)))...)
	return append(o, b...)
}
func span(traceID []byte, id byte, status uint64) []byte {
	tr := append([]byte(nil), traceID...)
	sp := bytes.Repeat([]byte{1}, 8)
	var b []byte
	b = append(b, f(1, tr)...)
	b = append(b, f(2, sp)...)
	start := make([]byte, 8)
	binary.LittleEndian.PutUint64(start, uint64(time.Now().UnixNano()-int64(time.Millisecond)))
	b = append(b, append([]byte{0x39}, start...)...)
	end := make([]byte, 8)
	binary.LittleEndian.PutUint64(end, uint64(time.Now().UnixNano()))
	b = append(b, append([]byte{0x41}, end...)...)
	st := uv(24)
	st = append(st, uv(status)...)
	b = append(b, f(15, st)...)
	return b
}
func main() {
	url := flag.String("url", "http://127.0.0.1:4318/v1/traces", "proxy traces endpoint")
	n := flag.Int("requests", 500, "requests to send")
	con := flag.Int("concurrency", 16, "concurrent requests")
	traces := flag.Int("traces", 0, "unique trace IDs, defaulting to request count")
	keepEvery := flag.Int("keep-every", 10, "mark every Nth request as an error trace")
	flag.Parse()
	if *traces <= 0 {
		*traces = *n
	}
	if *traces > 65535 || *keepEvery <= 0 {
		panic("-traces must be at most 65535 and -keep-every must be positive")
	}
	client := &http.Client{Timeout: 5 * time.Second}
	var wg sync.WaitGroup
	var ok, fail atomic.Int64
	start := time.Now()
	for w := 0; w < *con; w++ {
		wg.Add(1)
		go func(worker int) {
			defer wg.Done()
			for i := worker; i < *n; i += *con {
				traceNumber := i % *traces
				id := byte(traceNumber%250 + 1)
				traceID := make([]byte, 16)
				binary.BigEndian.PutUint16(traceID[14:], uint16(traceNumber))
				payload := f(1, f(2, f(2, span(traceID, id, func() uint64 {
					if i%*keepEvery == 0 {
						return 2
					}
					return 0
				}()))))
				req, e := http.NewRequest("POST", *url, bytes.NewReader(payload))
				if e == nil {
					req.Header.Set("Content-Type", "application/x-protobuf")
					var resp *http.Response
					resp, e = client.Do(req)
					if e == nil {
						io.Copy(io.Discard, resp.Body)
						resp.Body.Close()
						if resp.StatusCode/100 == 2 {
							ok.Add(1)
						} else {
							fail.Add(1)
						}
					}
				}
				if e != nil {
					fail.Add(1)
				}
			}
		}(w)
	}
	wg.Wait()
	fmt.Printf("requests=%d ok=%d failed=%d elapsed=%s\n", *n, ok.Load(), fail.Load(), time.Since(start))
	if fail.Load() > 0 {
		panic("load requests failed")
	}
}
