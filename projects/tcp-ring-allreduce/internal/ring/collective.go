package ring

import (
	"context"
	"errors"
	"fmt"
	"math"
	"net"
	"time"
)

const DefaultChunkElements = 512

// Config describes one rank in a ring all-reduce. Listener must already be
// bound before Run starts so a launcher can discover every endpoint first.
type Config struct {
	Rank          uint32
	Ranks         uint32
	RunID         string
	Peers         []string // one TCP endpoint per rank, including this rank
	Length        int
	Seed          uint64
	ChunkElements int
	Listener      net.Listener
	CorruptFirst  bool // test hook: send one frame with a deliberately bad CRC
}

// Result contains only a complete collective result. An error means no result
// is returned, even if some local elements were already reduced.
type Result struct {
	Rank             uint32 `json:"rank"`
	MatchesReference bool   `json:"matches_reference"`
	TransferredBytes uint64 `json:"transferred_bytes"`
	MaxBufferBytes   uint64 `json:"max_buffer_bytes"`
	BufferLimitBytes uint64 `json:"buffer_limit_bytes"`
	MaxFrameBytes    uint64 `json:"max_frame_bytes"`
	ElementsChecked  int    `json:"elements_checked"`
}

// Run performs reduce-scatter followed by all-gather using one full-duplex TCP
// connection from each rank to its successor. A length shorter than the rank
// count is valid: balanced partitions have zero-length shards, and those shards
// still exchange empty, sequenced frames so every peer follows the same ring.
func Run(ctx context.Context, cfg Config) (Result, error) {
	if err := validateConfig(cfg); err != nil {
		return Result{}, err
	}
	if ctx == nil {
		return Result{}, errors.New("nil collective context")
	}
	if cfg.ChunkElements == 0 {
		cfg.ChunkElements = DefaultChunkElements
	}
	if cfg.Listener == nil {
		return Result{}, errors.New("collective listener is required")
	}
	local := make([]float64, cfg.Length)
	for i := range local {
		local[i] = inputValue(cfg.Seed, cfg.Rank, i)
	}
	if cfg.Ranks == 1 {
		defer cfg.Listener.Close()
		matched, checked := compareReference(local, cfg)
		return Result{Rank: cfg.Rank, MatchesReference: matched, ElementsChecked: checked}, nil
	}
	stopClose := context.AfterFunc(ctx, func() { _ = cfg.Listener.Close() })
	defer stopClose()
	defer cfg.Listener.Close()

	next := (cfg.Rank + 1) % cfg.Ranks
	sendConn, recvConn, err := connectRing(ctx, cfg.Listener, cfg.Peers[next])
	if err != nil {
		return Result{}, fmt.Errorf("rank %d connect successor %d: %w", cfg.Rank, next, err)
	}
	closeConns := context.AfterFunc(ctx, func() {
		_ = sendConn.Close()
		_ = recvConn.Close()
	})
	defer closeConns()
	defer sendConn.Close()
	defer recvConn.Close()
	if err := sendConn.SetDeadline(deadlineOf(ctx)); err != nil {
		return Result{}, fmt.Errorf("rank %d set connection deadline: %w", cfg.Rank, err)
	}
	if err := recvConn.SetDeadline(deadlineOf(ctx)); err != nil {
		return Result{}, fmt.Errorf("rank %d set receive deadline: %w", cfg.Rank, err)
	}

	maxShard := maxPartition(cfg.Length, cfg.Ranks)
	fragments := maxShard / cfg.ChunkElements
	if maxShard%cfg.ChunkElements != 0 {
		fragments++
	}
	if fragments == 0 {
		fragments = 1
	}
	if uint64(fragments)*uint64(cfg.Ranks) > math.MaxUint32 {
		return Result{}, errors.New("vector/rank combination exceeds protocol chunk identity space")
	}
	maxPayload := uint64(cfg.ChunkElements) * 8
	if maxPayload > math.MaxUint32 || maxPayload > uint64(MaxFramePayloadBytes) {
		return Result{}, errors.New("chunk payload exceeds protocol length field")
	}
	if maxPayload+HeaderSize > math.MaxInt32 {
		return Result{}, errors.New("frame exceeds supported TCP write size")
	}
	result := Result{
		Rank:             cfg.Rank,
		MaxFrameBytes:    uint64(HeaderSize) + maxPayload,
		BufferLimitBytes: 2*maxPayload + 3*HeaderSize + 2*payloadBlockBytes,
	}
	state := transferState{sendConn: sendConn, recvConn: recvConn, cfg: cfg, maxPayload: uint32(maxPayload), result: &result, corruptNext: cfg.CorruptFirst}

	// Ring reduce-scatter. Each step sends one partial shard clockwise and
	// receives the preceding shard, adding this rank's local contribution.
	for step := uint32(0); step < cfg.Ranks-1; step++ {
		sendShard := (cfg.Rank + cfg.Ranks - step) % cfg.Ranks
		recvShard := (cfg.Rank + cfg.Ranks - step - 1) % cfg.Ranks
		if err := state.exchangeShard(ctx, PhaseReduceScatter, step, sendShard, recvShard, local, true, fragments); err != nil {
			return Result{}, err
		}
	}

	// Ring all-gather circulates fully reduced shards. After the reduce-scatter,
	// rank r owns shard r+1; each round sends the most recently received shard.
	for step := uint32(0); step < cfg.Ranks-1; step++ {
		sendShard := (cfg.Rank + cfg.Ranks + 1 - step) % cfg.Ranks
		recvShard := (cfg.Rank + cfg.Ranks - step) % cfg.Ranks
		if err := state.exchangeShard(ctx, PhaseAllGather, step, sendShard, recvShard, local, false, fragments); err != nil {
			return Result{}, err
		}
	}

	result.MatchesReference, result.ElementsChecked = compareReference(local, cfg)
	if !result.MatchesReference {
		return Result{}, fmt.Errorf("rank %d output differs from sequential reference", cfg.Rank)
	}
	return result, nil
}

func validateConfig(cfg Config) error {
	if cfg.Ranks == 0 || cfg.Rank >= cfg.Ranks {
		return errors.New("rank must be less than a nonzero rank count")
	}
	if cfg.Length < 0 {
		return errors.New("vector length cannot be negative")
	}
	if len(cfg.RunID) != 16 {
		return errors.New("run identity must contain exactly 16 bytes")
	}
	if len(cfg.Peers) != int(cfg.Ranks) {
		return errors.New("peer endpoint count must equal rank count")
	}
	if cfg.ChunkElements < 0 || cfg.ChunkElements > math.MaxUint32/8 {
		return errors.New("chunk element count is outside protocol bounds")
	}
	return nil
}

func connectRing(ctx context.Context, listener net.Listener, successor string) (net.Conn, net.Conn, error) {
	// The launcher starts independent processes, so listener activation is not
	// simultaneous. Bounded dialing here is startup coordination only; a failed
	// collective or protocol exchange is returned without retry.
	accepted := make(chan net.Conn, 1)
	acceptErr := make(chan error, 1)
	go func() {
		conn, err := listener.Accept()
		if err != nil {
			acceptErr <- err
			return
		}
		accepted <- conn
	}()
	var outgoing net.Conn
	dialer := net.Dialer{Timeout: 200 * time.Millisecond}
	for {
		conn, err := dialer.DialContext(ctx, "tcp", successor)
		if err == nil {
			outgoing = conn
			break
		}
		if ctx.Err() != nil {
			return nil, nil, ctx.Err()
		}
		select {
		case <-ctx.Done():
			return nil, nil, ctx.Err()
		case err := <-acceptErr:
			return nil, nil, fmt.Errorf("accept predecessor: %w", err)
		case <-time.After(20 * time.Millisecond):
		}
	}
	select {
	case incoming := <-accepted:
		// Outgoing sockets target the successor; the accepted socket carries
		// frames arriving from the predecessor. In a two-rank ring these are
		// separate sockets between the same pair of processes.
		return outgoing, incoming, nil
	case err := <-acceptErr:
		_ = outgoing.Close()
		return nil, nil, fmt.Errorf("accept predecessor: %w", err)
	case <-ctx.Done():
		_ = outgoing.Close()
		return nil, nil, ctx.Err()
	}
}

type transferState struct {
	sendConn    net.Conn
	recvConn    net.Conn
	cfg         Config
	maxPayload  uint32
	result      *Result
	corruptNext bool
}

func (s *transferState) exchangeShard(ctx context.Context, phase Phase, step, sendShard, recvShard uint32, vector []float64, reduce bool, fragments int) error {
	for fragment := 0; fragment < fragments; fragment++ {
		sendValues := shardFragment(vector, s.cfg.Length, s.cfg.Ranks, sendShard, fragment, s.cfg.ChunkElements)
		recvCount := fragmentCount(s.cfg.Length, s.cfg.Ranks, recvShard, fragment, s.cfg.ChunkElements)
		sendID := sendShard*uint32(fragments) + uint32(fragment)
		recvID := recvShard*uint32(fragments) + uint32(fragment)
		out := Frame{Version: ProtocolVersion, RunID: s.cfg.RunID, From: s.cfg.Rank, To: (s.cfg.Rank + 1) % s.cfg.Ranks, Phase: phase, Step: step, Chunk: sendID, Payload: sendValues}
		expected := Frame{Version: ProtocolVersion, RunID: s.cfg.RunID, From: (s.cfg.Rank + s.cfg.Ranks - 1) % s.cfg.Ranks, To: s.cfg.Rank, Phase: phase, Step: step, Chunk: recvID}
		type outcome struct {
			frame Frame
			err   error
		}
		sendDone := make(chan error, 1)
		recvDone := make(chan outcome, 1)
		go func() { sendDone <- s.send(out) }()
		go func() {
			frame, err := Decode(s.recvConn, s.maxPayload)
			recvDone <- outcome{frame: frame, err: err}
		}()
		var sendErr error
		var incoming Frame
		for i := 0; i < 2; i++ {
			select {
			case sendErr = <-sendDone:
				if sendErr != nil {
					_ = s.sendConn.Close()
					_ = s.recvConn.Close()
					return fmt.Errorf("rank %d %s step %d chunk %d send: %w", s.cfg.Rank, phase, step, sendID, sendErr)
				}
			case received := <-recvDone:
				if received.err != nil {
					_ = s.sendConn.Close()
					_ = s.recvConn.Close()
					return fmt.Errorf("rank %d %s step %d expected chunk %d receive: %w", s.cfg.Rank, phase, step, recvID, received.err)
				}
				incoming = received.frame
				if err := validateIncoming(expected, incoming, recvCount); err != nil {
					_ = s.sendConn.Close()
					_ = s.recvConn.Close()
					return fmt.Errorf("rank %d rejected peer frame: %w", s.cfg.Rank, err)
				}
			case <-ctx.Done():
				_ = s.sendConn.Close()
				_ = s.recvConn.Close()
				return fmt.Errorf("rank %d collective deadline: %w", s.cfg.Rank, ctx.Err())
			}
		}
		inflightBytes := uint64(len(sendValues)+len(incoming.Payload))*8 + 3*uint64(HeaderSize) + 2*payloadBlockBytes
		if inflightBytes > s.result.MaxBufferBytes {
			s.result.MaxBufferBytes = inflightBytes
		}
		if reduce {
			start, _ := partition(s.cfg.Length, s.cfg.Ranks, recvShard)
			offset := fragment * s.cfg.ChunkElements
			for i := 0; i < recvCount; i++ {
				vector[start+offset+i] += incoming.Payload[i]
			}
		} else {
			start, _ := partition(s.cfg.Length, s.cfg.Ranks, recvShard)
			offset := fragment * s.cfg.ChunkElements
			copy(vector[start+offset:start+offset+recvCount], incoming.Payload)
		}
	}
	return nil
}

func (s *transferState) send(frame Frame) error {
	writer := &frameWriter{conn: s.sendConn, corrupt: s.corruptNext}
	s.corruptNext = false
	if err := Encode(writer, frame); err != nil {
		return err
	}
	s.result.TransferredBytes += writer.bytes
	return nil
}

// frameWriter flips a byte in the encoded checksum only when a corruption test
// is requested; normal payloads stream with the codec's fixed-size scratch.
type frameWriter struct {
	conn    net.Conn
	offset  int
	corrupt bool
	bytes   uint64
}

func (w *frameWriter) Write(p []byte) (int, error) {
	data := p
	index := ChecksumOffset - w.offset
	if w.corrupt && index >= 0 && index < len(p) {
		data = append([]byte(nil), p...)
		data[index] ^= 0x80
		w.corrupt = false
	}
	n, err := w.conn.Write(data)
	w.offset += n
	w.bytes += uint64(n)
	return n, err
}

func validateIncoming(expected, actual Frame, payloadCount int) error {
	if actual.Version != ProtocolVersion || actual.RunID != expected.RunID || actual.From != expected.From || actual.To != expected.To || actual.Phase != expected.Phase || actual.Step != expected.Step || actual.Chunk != expected.Chunk {
		return fmt.Errorf("sequence/peer mismatch: expected run=%q %s step=%d chunk=%d from=%d to=%d, got run=%q %s step=%d chunk=%d from=%d to=%d", expected.RunID, expected.Phase, expected.Step, expected.Chunk, expected.From, expected.To, actual.RunID, actual.Phase, actual.Step, actual.Chunk, actual.From, actual.To)
	}
	if len(actual.Payload) != payloadCount {
		return fmt.Errorf("payload length mismatch for chunk %d: got %d values, want %d", expected.Chunk, len(actual.Payload), payloadCount)
	}
	return nil
}

func (p Phase) String() string {
	switch p {
	case PhaseReduceScatter:
		return "reduce-scatter"
	case PhaseAllGather:
		return "all-gather"
	default:
		return fmt.Sprintf("phase-%d", p)
	}
}

func partition(length int, ranks, shard uint32) (int, int) {
	base := length / int(ranks)
	extra := length % int(ranks)
	s := int(shard)
	count := base
	if s < extra {
		count++
	}
	start := s*base + min(s, extra)
	return start, count
}

func maxPartition(length int, ranks uint32) int {
	_, count := partition(length, ranks, 0)
	return count
}

func fragmentCount(length int, ranks, shard uint32, fragment, chunkElements int) int {
	_, count := partition(length, ranks, shard)
	remaining := count - fragment*chunkElements
	if remaining <= 0 {
		return 0
	}
	if remaining > chunkElements {
		return chunkElements
	}
	return remaining
}

func shardFragment(vector []float64, length int, ranks, shard uint32, fragment, chunkElements int) []float64 {
	start, _ := partition(length, ranks, shard)
	count := fragmentCount(length, ranks, shard, fragment, chunkElements)
	begin := start + fragment*chunkElements
	return append([]float64(nil), vector[begin:begin+count]...)
}

func compareReference(vector []float64, cfg Config) (bool, int) {
	for i, got := range vector {
		var expected float64
		for rank := uint32(0); rank < cfg.Ranks; rank++ {
			expected += inputValue(cfg.Seed, rank, i)
		}
		if math.Float64bits(got) != math.Float64bits(expected) {
			return false, i
		}
	}
	return true, len(vector)
}

// inputValue is shared by all ranks; the rank coordinate makes every local
// vector distinct, while integer construction keeps the reference exact.
func inputValue(seed uint64, rank uint32, index int) float64 {
	x := seed + uint64(rank)*0x9e3779b97f4a7c15 + uint64(index)*0xbf58476d1ce4e5b9
	x ^= x >> 30
	x *= 0xbf58476d1ce4e5b9
	x ^= x >> 27
	x *= 0x94d049bb133111eb
	x ^= x >> 31
	return float64(int64(x%2000001) - 1000000)
}

func deadlineOf(ctx context.Context) time.Time {
	if deadline, ok := ctx.Deadline(); ok {
		return deadline
	}
	return time.Time{}
}
