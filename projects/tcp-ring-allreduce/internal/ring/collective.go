package ring

import (
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"hash/fnv"
	"math"
	"net"
	"time"

	"tcp-ring-allreduce/transport"
)

const (
	DefaultChunkElements = 256
	DefaultTimeout       = 10 * time.Second
	maxAbortMessageBytes = 256
)

// Config describes one rank in a TCP ring. Listener must be bound before Run
// starts so a launcher can publish all rank endpoints first.
type Config struct {
	Rank          uint32
	Ranks         uint32
	Epoch         uint64
	CollectiveID  uint64
	RunID         string // retained for the original rank command
	Peers         []string
	Length        int
	Seed          uint64
	ChunkElements int
	MaxPayload    uint32
	Listener      net.Listener
	InjectFailure bool
	CorruptFirst  bool // retained for the original launcher fault test
}

// Result describes a complete rank-local result and its bounded communication
// buffers. Input and output tensor storage is excluded from the buffer values.
type Result struct {
	Rank             uint32 `json:"rank"`
	MatchesReference bool   `json:"matches_reference"`
	TransferredBytes uint64 `json:"transferred_bytes"`
	MaxBufferBytes   uint64 `json:"max_buffer_bytes"`
	BufferLimitBytes uint64 `json:"buffer_limit_bytes"`
	MaxFrameBytes    uint64 `json:"max_frame_bytes"`
	ElementsChecked  int    `json:"elements_checked"`
}

// Stats reports the transport cost and communication-buffer bounds of one
// completed collective. Tensor storage is excluded from the buffer values.
type Stats struct {
	TransferredBytes uint64
	MaxBufferBytes   uint64
	BufferLimitBytes uint64
	MaxFrameBytes    uint64
}

// Run performs an FP32 sum all-reduce using ring reduce-scatter followed by
// ring all-gather. Each element is accumulated in the order starting at its
// owning shard's rank and proceeding clockwise through the membership. The
// FP32 additions therefore have a deterministic, shard-specific reduction
// order on every rank.
func Run(ctx context.Context, cfg Config) (Result, error) {
	if err := validateConfig(cfg); err != nil {
		return Result{}, err
	}
	local := make([]float32, cfg.Length)
	for i := range local {
		local[i] = inputValue(cfg.Seed, cfg.Rank, i)
	}
	result, err := runCollective(ctx, cfg, local)
	if err != nil {
		return Result{}, err
	}
	result.MatchesReference, result.ElementsChecked = compareReference(local, cfg)
	if !result.MatchesReference {
		return Result{}, fmt.Errorf("rank %d output differs from sequential FP32 ring-order reference at element %d", cfg.Rank, result.ElementsChecked)
	}
	return result, nil
}

// AllReduce sums a caller-provided FP32 tensor across the ring. It preserves
// input and returns a separate result tensor, along with bounded transport
// statistics. Config.Length must equal len(input).
func AllReduce(ctx context.Context, cfg Config, input []float32) ([]float32, Stats, error) {
	if len(input) != cfg.Length {
		return nil, Stats{}, fmt.Errorf("input length %d does not match configured tensor length %d", len(input), cfg.Length)
	}
	output := append([]float32(nil), input...)
	result, err := runCollective(ctx, cfg, output)
	if err != nil {
		return nil, Stats{}, err
	}
	return output, Stats{
		TransferredBytes: result.TransferredBytes,
		MaxBufferBytes:   result.MaxBufferBytes,
		BufferLimitBytes: result.BufferLimitBytes,
		MaxFrameBytes:    result.MaxFrameBytes,
	}, nil
}

func runCollective(ctx context.Context, cfg Config, local []float32) (Result, error) {
	if ctx == nil {
		return Result{}, errors.New("nil collective context")
	}
	if err := validateConfig(cfg); err != nil {
		return Result{}, err
	}
	if cfg.ChunkElements == 0 {
		cfg.ChunkElements = DefaultChunkElements
	}
	if cfg.MaxPayload == 0 {
		cfg.MaxPayload = transport.MaxPayloadBytes
	}
	if cfg.MaxPayload > transport.MaxPayloadBytes {
		cfg.MaxPayload = transport.MaxPayloadBytes
	}
	maxElementsPerFrame := int(cfg.MaxPayload / 4)
	if cfg.ChunkElements > maxElementsPerFrame {
		cfg.ChunkElements = maxElementsPerFrame
	}
	if cfg.ChunkElements < 1 {
		return Result{}, errors.New("maximum frame payload must fit at least one FP32 value")
	}

	deadlineCtx := ctx
	if _, ok := ctx.Deadline(); !ok {
		var cancel context.CancelFunc
		deadlineCtx, cancel = context.WithTimeout(ctx, DefaultTimeout)
		defer cancel()
	}
	if cfg.Listener == nil {
		return Result{}, errors.New("collective listener is required")
	}
	stopListenerClose := context.AfterFunc(deadlineCtx, func() { _ = cfg.Listener.Close() })
	defer stopListenerClose()
	defer cfg.Listener.Close()

	epoch, collectiveID := identifiers(cfg)
	if cfg.Ranks == 1 {
		if err := deadlineCtx.Err(); err != nil {
			return Result{}, err
		}
		return Result{Rank: cfg.Rank}, nil
	}

	next := (cfg.Rank + 1) % cfg.Ranks
	sendConn, recvConn, err := connectRing(deadlineCtx, cfg.Listener, cfg.Peers[next])
	if err != nil {
		return Result{}, fmt.Errorf("rank %d connect successor %d: %w", cfg.Rank, next, err)
	}
	closeOnCancel := context.AfterFunc(deadlineCtx, func() {
		_ = sendConn.Close()
		_ = recvConn.Close()
	})
	defer closeOnCancel()
	defer sendConn.Close()
	defer recvConn.Close()

	maxShard := maxPartition(cfg.Length, cfg.Ranks)
	fragments := maxShard / cfg.ChunkElements
	if maxShard%cfg.ChunkElements != 0 {
		fragments++
	}
	if fragments == 0 {
		fragments = 1
	}
	if uint64(fragments) > uint64(math.MaxUint32)/uint64(cfg.Ranks) {
		return Result{}, errors.New("tensor/rank combination exceeds protocol chunk identity space")
	}
	maxPayload := uint64(cfg.ChunkElements) * 4
	if maxPayload > uint64(cfg.MaxPayload) {
		return Result{}, errors.New("chunk payload exceeds configured bound")
	}
	result := Result{
		Rank:             cfg.Rank,
		BufferLimitBytes: 2*maxPayload + 2*transport.HeaderSize,
		MaxFrameBytes:    uint64(transport.HeaderSize) + maxPayload,
	}
	state := transferState{
		sendConn:    sendConn,
		recvConn:    recvConn,
		cfg:         cfg,
		epoch:       epoch,
		collective:  collectiveID,
		maxPayload:  uint32(maxPayload),
		result:      &result,
		corruptNext: cfg.CorruptFirst,
		deadline:    deadlineOf(deadlineCtx),
	}
	if err := state.ready(deadlineCtx); err != nil {
		return Result{}, err
	}

	for round := uint32(0); round < cfg.Ranks-1; round++ {
		sendShard := (cfg.Rank + cfg.Ranks - round) % cfg.Ranks
		recvShard := (cfg.Rank + cfg.Ranks - round - 1) % cfg.Ranks
		if err := state.exchangeShard(deadlineCtx, transport.PhaseReduceScatter, round, sendShard, recvShard, local, true, fragments); err != nil {
			return Result{}, err
		}
		if cfg.InjectFailure && round == 0 {
			// Finish one real reduce-scatter round, then disappear without an
			// abort frame so the peers must detect and propagate the disconnect.
			_ = sendConn.Close()
			_ = recvConn.Close()
			return Result{}, errors.New("injected peer failure after first reduce-scatter round")
		}
	}

	// After reduce-scatter rank r owns shard r+1. Each all-gather round sends
	// the shard received in the preceding round and advances it clockwise.
	for round := uint32(0); round < cfg.Ranks-1; round++ {
		sendShard := (cfg.Rank + cfg.Ranks + 1 - round) % cfg.Ranks
		recvShard := (cfg.Rank + cfg.Ranks - round) % cfg.Ranks
		if err := state.exchangeShard(deadlineCtx, transport.PhaseAllGather, round, sendShard, recvShard, local, false, fragments); err != nil {
			return Result{}, err
		}
	}

	return result, nil
}

func validateConfig(cfg Config) error {
	if cfg.Ranks == 0 || cfg.Rank >= cfg.Ranks {
		return errors.New("rank must be less than a nonzero rank count")
	}
	if cfg.Length < 0 {
		return errors.New("tensor length cannot be negative")
	}
	if len(cfg.Peers) != int(cfg.Ranks) {
		return errors.New("peer endpoint count must equal rank count")
	}
	if cfg.ChunkElements < 0 {
		return errors.New("chunk element count cannot be negative")
	}
	if cfg.MaxPayload > transport.MaxPayloadBytes {
		return errors.New("maximum frame payload exceeds protocol limit")
	}
	return nil
}

func identifiers(cfg Config) (uint64, uint64) {
	if cfg.RunID == "" {
		return cfg.Epoch, cfg.CollectiveID
	}
	hash := fnv.New64a()
	_, _ = hash.Write([]byte(cfg.RunID))
	return cfg.Epoch, cfg.CollectiveID ^ hash.Sum64()
}

func connectRing(ctx context.Context, listener net.Listener, successor string) (net.Conn, net.Conn, error) {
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
	dialer := net.Dialer{Timeout: 200 * time.Millisecond}
	var outgoing net.Conn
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
		case acceptError := <-acceptErr:
			return nil, nil, fmt.Errorf("accept predecessor: %w", acceptError)
		case <-time.After(20 * time.Millisecond):
		}
	}
	select {
	case incoming := <-accepted:
		return outgoing, incoming, nil
	case acceptError := <-acceptErr:
		_ = outgoing.Close()
		return nil, nil, fmt.Errorf("accept predecessor: %w", acceptError)
	case <-ctx.Done():
		_ = outgoing.Close()
		return nil, nil, ctx.Err()
	}
}

type transferState struct {
	sendConn    net.Conn
	recvConn    net.Conn
	cfg         Config
	epoch       uint64
	collective  uint64
	maxPayload  uint32
	result      *Result
	corruptNext bool
	deadline    time.Time
}

func (s *transferState) exchangeShard(ctx context.Context, phase transport.Phase, round, sendShard, recvShard uint32, vector []float32, reduce bool, fragments int) error {
	for fragment := 0; fragment < fragments; fragment++ {
		payload := encodeShard(vector, s.cfg.Length, s.cfg.Ranks, sendShard, fragment, s.cfg.ChunkElements)
		sendChunk := sendShard*uint32(fragments) + uint32(fragment)
		recvChunk := recvShard*uint32(fragments) + uint32(fragment)
		out := transport.Frame{
			Epoch:        s.epoch,
			CollectiveID: s.collective,
			Round:        round,
			Phase:        phase,
			From:         s.cfg.Rank,
			To:           (s.cfg.Rank + 1) % s.cfg.Ranks,
			Chunk:        sendChunk,
			Payload:      payload,
		}
		expected := transport.Expected{
			Epoch:        s.epoch,
			CollectiveID: s.collective,
			Round:        round,
			Phase:        phase,
			From:         (s.cfg.Rank + s.cfg.Ranks - 1) % s.cfg.Ranks,
			To:           s.cfg.Rank,
			Chunk:        recvChunk,
		}
		type sendOutcome struct {
			bytes uint64
			err   error
		}
		type receiveOutcome struct {
			frame transport.Frame
			bytes uint64
			err   error
		}
		sendDone := make(chan sendOutcome, 1)
		receiveDone := make(chan receiveOutcome, 1)
		go func() {
			bytes, err := s.write(out)
			sendDone <- sendOutcome{bytes: bytes, err: err}
		}()
		go func() {
			frame, bytes, err := transport.ReadFrameDeadline(s.recvConn, s.maxPayload, deadlineOf(ctx))
			receiveDone <- receiveOutcome{frame: frame, bytes: bytes, err: err}
		}()

		var sent sendOutcome
		var received receiveOutcome
		sendComplete := false
		receiveComplete := false
		for !sendComplete || !receiveComplete {
			select {
			case sent = <-sendDone:
				sendComplete = true
			case received = <-receiveDone:
				receiveComplete = true
			case <-ctx.Done():
				_ = s.sendConn.Close()
				_ = s.recvConn.Close()
				return fmt.Errorf("rank %d phase %d round %d collective deadline: %w", s.cfg.Rank, phase, round, ctx.Err())
			}
			if (sendComplete && sent.err != nil) || (receiveComplete && received.err != nil) {
				break
			}
		}
		if sent.bytes != 0 {
			s.result.TransferredBytes += sent.bytes
		}
		if sent.err != nil || received.err != nil {
			if !sendComplete {
				select {
				case sent = <-sendDone:
					sendComplete = true
					if sent.bytes != 0 {
						s.result.TransferredBytes += sent.bytes
					}
				case <-ctx.Done():
				}
			}
			cause := received.err
			if cause == nil {
				cause = sent.err
			}
			if sendComplete && sent.err == nil {
				// The stream is reusable only after the previous frame was fully
				// written. A partial frame cannot be followed by an abort header.
				s.broadcastAbort(round, phase, cause)
			}
			_ = s.sendConn.Close()
			_ = s.recvConn.Close()
			return fmt.Errorf("rank %d phase %d round %d chunk %d transport: %w", s.cfg.Rank, phase, round, recvChunk, cause)
		}
		if err := received.frame.ValidateExpected(expected); err != nil {
			if received.frame.Phase == transport.PhaseAbort && received.frame.Epoch == s.epoch && received.frame.CollectiveID == s.collective && received.frame.From == expected.From && received.frame.To == expected.To {
				s.broadcastAbort(round, phase, errors.New(string(received.frame.Payload)))
				_ = s.sendConn.Close()
				_ = s.recvConn.Close()
				return fmt.Errorf("rank %d received collective abort at phase %d round %d: %s", s.cfg.Rank, phase, round, string(received.frame.Payload))
			}
			s.broadcastAbort(round, phase, err)
			_ = s.sendConn.Close()
			_ = s.recvConn.Close()
			return fmt.Errorf("rank %d rejected peer frame: %w", s.cfg.Rank, err)
		}
		expectedBytes := fragmentCount(s.cfg.Length, s.cfg.Ranks, recvShard, fragment, s.cfg.ChunkElements) * 4
		if len(received.frame.Payload) != expectedBytes {
			err := fmt.Errorf("payload size mismatch for chunk %d: got %d bytes, want %d", recvChunk, len(received.frame.Payload), expectedBytes)
			s.broadcastAbort(round, phase, err)
			_ = s.sendConn.Close()
			_ = s.recvConn.Close()
			return fmt.Errorf("rank %d rejected peer payload: %w", s.cfg.Rank, err)
		}
		inflight := uint64(len(payload)+len(received.frame.Payload)) + 2*transport.HeaderSize
		if inflight > s.result.MaxBufferBytes {
			s.result.MaxBufferBytes = inflight
		}
		start, _ := partition(s.cfg.Length, s.cfg.Ranks, recvShard)
		offset := fragment * s.cfg.ChunkElements
		for i := 0; i < len(received.frame.Payload)/4; i++ {
			value := math.Float32frombits(binary.LittleEndian.Uint32(received.frame.Payload[i*4:]))
			index := start + offset + i
			if reduce {
				vector[index] = vector[index] + value
			} else {
				vector[index] = value
			}
		}
	}
	return nil
}

func (s *transferState) write(frame transport.Frame) (uint64, error) {
	if err := s.sendConn.SetWriteDeadline(s.deadline); err != nil {
		return 0, err
	}
	corrupt := s.corruptNext && frame.Phase == transport.PhaseReduceScatter
	writer := &countingWriter{conn: s.sendConn, corrupt: corrupt}
	if corrupt {
		s.corruptNext = false
	}
	if err := transport.WriteFrame(writer, frame); err != nil {
		return writer.bytes, err
	}
	return writer.bytes, nil
}

// ready exchanges a membership/collective-scoped control frame before data
// movement. It ensures an injected peer failure occurs only after every rank
// has established its predecessor and successor TCP links.
func (s *transferState) ready(ctx context.Context) error {
	frame := transport.Frame{
		Epoch:        s.epoch,
		CollectiveID: s.collective,
		Round:        0,
		Phase:        transport.PhaseReady,
		From:         s.cfg.Rank,
		To:           (s.cfg.Rank + 1) % s.cfg.Ranks,
	}
	written, err := s.write(frame)
	if err != nil {
		return fmt.Errorf("rank %d write readiness frame: %w", s.cfg.Rank, err)
	}
	s.result.TransferredBytes += written
	expected := transport.Expected{
		Epoch:        s.epoch,
		CollectiveID: s.collective,
		Round:        0,
		Phase:        transport.PhaseReady,
		From:         (s.cfg.Rank + s.cfg.Ranks - 1) % s.cfg.Ranks,
		To:           s.cfg.Rank,
	}
	received, readBytes, err := transport.ReadFrameDeadline(s.recvConn, s.maxPayload, deadlineOf(ctx))
	if err != nil {
		s.broadcastAbort(0, transport.PhaseReady, err)
		return fmt.Errorf("rank %d read readiness frame: %w", s.cfg.Rank, err)
	}
	s.result.TransferredBytes += readBytes
	if err := received.ValidateExpected(expected); err != nil {
		if received.Phase == transport.PhaseAbort && received.Epoch == s.epoch && received.CollectiveID == s.collective && received.From == expected.From && received.To == expected.To {
			s.broadcastAbort(0, transport.PhaseReady, errors.New(string(received.Payload)))
			return fmt.Errorf("rank %d received collective abort during readiness: %s", s.cfg.Rank, string(received.Payload))
		}
		s.broadcastAbort(0, transport.PhaseReady, err)
		return fmt.Errorf("rank %d rejected readiness frame: %w", s.cfg.Rank, err)
	}
	if s.result.MaxBufferBytes < 2*transport.HeaderSize {
		s.result.MaxBufferBytes = 2 * transport.HeaderSize
	}
	return nil
}

func (s *transferState) broadcastAbort(round uint32, phase transport.Phase, cause error) {
	message := "collective aborted"
	if cause != nil {
		message = cause.Error()
	}
	messageBytes := []byte(message)
	messageLimit := min(int(s.maxPayload), maxAbortMessageBytes)
	if len(messageBytes) > messageLimit {
		messageBytes = messageBytes[:messageLimit]
	}
	frame := transport.Frame{
		Epoch:        s.epoch,
		CollectiveID: s.collective,
		Round:        round,
		Phase:        transport.PhaseAbort,
		From:         s.cfg.Rank,
		To:           (s.cfg.Rank + 1) % s.cfg.Ranks,
		Payload:      messageBytes,
	}
	_, _ = s.write(frame)
}

type countingWriter struct {
	conn    net.Conn
	offset  int
	corrupt bool
	bytes   uint64
}

func (w *countingWriter) Write(payload []byte) (int, error) {
	data := payload
	if w.corrupt && w.offset <= transport.HeaderSize && w.offset+len(payload) > transport.HeaderSize {
		data = append([]byte(nil), payload...)
		data[transport.HeaderSize-w.offset] ^= 0x80
		w.corrupt = false
	}
	n, err := w.conn.Write(data)
	w.offset += n
	w.bytes += uint64(n)
	return n, err
}

func encodeShard(vector []float32, length int, ranks, shard uint32, fragment, chunkElements int) []byte {
	start, _ := partition(length, ranks, shard)
	count := fragmentCount(length, ranks, shard, fragment, chunkElements)
	begin := start + fragment*chunkElements
	payload := make([]byte, count*4)
	for i, value := range vector[begin : begin+count] {
		binary.LittleEndian.PutUint32(payload[i*4:], math.Float32bits(value))
	}
	return payload
}

func partition(length int, ranks, shard uint32) (int, int) {
	base := length / int(ranks)
	extra := length % int(ranks)
	index := int(shard)
	count := base
	if index < extra {
		count++
	}
	start := index*base + min(index, extra)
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
	return min(remaining, chunkElements)
}

func compareReference(vector []float32, cfg Config) (bool, int) {
	for index, actual := range vector {
		shard := shardForIndex(index, cfg.Length, cfg.Ranks)
		var expected float32
		for offset := uint32(0); offset < cfg.Ranks; offset++ {
			rank := (shard + offset) % cfg.Ranks
			if offset == 0 {
				expected = inputValue(cfg.Seed, rank, index)
			} else {
				expected = expected + inputValue(cfg.Seed, rank, index)
			}
		}
		if math.Float32bits(actual) != math.Float32bits(expected) {
			return false, index
		}
	}
	return true, len(vector)
}

func shardForIndex(index, length int, ranks uint32) uint32 {
	base := length / int(ranks)
	extra := length % int(ranks)
	wideEnd := (base + 1) * extra
	if index < wideEnd {
		return uint32(index / (base + 1))
	}
	if base == 0 {
		return uint32(index)
	}
	return uint32(extra + (index-wideEnd)/base)
}

func inputValue(seed uint64, rank uint32, index int) float32 {
	x := seed + uint64(rank)*0x9e3779b97f4a7c15 + uint64(index)*0xbf58476d1ce4e5b9
	x ^= x >> 30
	x *= 0xbf58476d1ce4e5b9
	x ^= x >> 27
	x *= 0x94d049bb133111eb
	x ^= x >> 31
	// Distinct signs and exponent ranges make FP32 rounding observable while
	// keeping all values finite and comfortably within the scalar reference.
	exponent := uint32(112 + (x>>32)%24)
	bits := exponent<<23 | uint32(x>>41)&0x7fffff
	if x&1 != 0 {
		bits |= 1 << 31
	}
	return math.Float32frombits(bits)
}

func deadlineOf(ctx context.Context) time.Time {
	deadline, _ := ctx.Deadline()
	return deadline
}
