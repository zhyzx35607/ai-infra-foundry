package sseclient

import (
	"context"
	"errors"
	"fmt"
	"io"
	"strconv"
	"time"
)

// Transport opens a response beginning strictly after cursor. Implementations
// must honor ctx while establishing the request and reading its body.
type Transport interface {
	Open(ctx context.Context, cursor string) (io.ReadCloser, error)
}

// GapError means the requested cursor has expired from server retention.
type GapError struct{ Requested, Earliest string }

func (e *GapError) Error() string {
	return fmt.Sprintf("SSE cursor %q expired; earliest retained cursor is %q", e.Requested, e.Earliest)
}

// GapHandler decides whether a retention gap can be recovered. Returning nil
// accepts the gap and advances the checkpoint to Earliest; otherwise Run stops.
type GapHandler func(context.Context, *GapError) error

// Handler processes one event. Returning nil acknowledges it and commits its
// ID before the next event is delivered. A failure leaves it replayable.
type Handler func(context.Context, Event) error

type ClientConfig struct {
	InitialRetry  time.Duration
	MaxRetry      time.Duration
	MaxReconnects int // zero means unlimited
	Limits        Limits
	OnGap         GapHandler
	// CompareIDs optionally imposes an application-specific order on opaque IDs.
	// When set, older events are suppressed. Use DetectGap to identify missing IDs.
	CompareIDs func(previous, next string) int
	DetectGap  func(previous, next string) bool
	Sleep      func(context.Context, time.Duration) error
}

// Client consumes a server stream and persists acknowledged IDs. It is safe for
// one Run invocation at a time; concurrent runs on one store are unsupported.
type Client struct {
	Transport Transport
	Store     CheckpointStore
	Config    ClientConfig
}

func (c *Client) defaults() ClientConfig {
	cfg := c.Config
	if cfg.InitialRetry <= 0 {
		cfg.InitialRetry = time.Second
	}
	if cfg.MaxRetry <= 0 {
		cfg.MaxRetry = 30 * time.Second
	}
	if cfg.Sleep == nil {
		cfg.Sleep = sleepContext
	}
	return cfg
}
func sleepContext(ctx context.Context, d time.Duration) error {
	t := time.NewTimer(d)
	defer t.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-t.C:
		return nil
	}
}

// Run reconnects until ctx is canceled or a non-retryable error occurs. A
// server retry directive replaces the current delay; otherwise delay doubles
// with a configured ceiling. Event IDs are committed only after Handler succeeds.
func (c *Client) Run(ctx context.Context, handler Handler) error {
	if c.Transport == nil || c.Store == nil || handler == nil {
		return errors.New("transport, checkpoint store, and handler are required")
	}
	cfg := c.defaults()
	cursor, err := c.Store.Load(ctx)
	if err != nil {
		return fmt.Errorf("load checkpoint: %w", err)
	}
	delay, reconnects := cfg.InitialRetry, 0
	for {
		if err := ctx.Err(); err != nil {
			return err
		}
		body, openErr := c.Transport.Open(ctx, cursor.ID)
		if openErr != nil {
			var gap *GapError
			if errors.As(openErr, &gap) {
				if cfg.OnGap == nil {
					return gap
				}
				if err := cfg.OnGap(ctx, gap); err != nil {
					return fmt.Errorf("recover retention gap: %w", err)
				}
				if gap.Earliest != "" {
					cursor = Cursor{ID: gap.Earliest}
					if err := c.Store.Commit(ctx, cursor); err != nil {
						return fmt.Errorf("commit gap cursor: %w", err)
					}
				}
			} else if ctx.Err() != nil {
				return ctx.Err()
			}
		} else {
			parser := NewParser(cfg.Limits)
			buf := make([]byte, 4096)
			for {
				n, readErr := body.Read(buf)
				if n > 0 {
					events, parseErr := parser.Feed(buf[:n])
					if parseErr != nil {
						body.Close()
						return parseErr
					}
					for _, ev := range events {
						if ev.HasRetry {
							delay = ev.Retry
							if delay > cfg.MaxRetry {
								delay = cfg.MaxRetry
							}
						}
						if !ev.HasData && ev.Type == "" {
							continue
						}
						if ev.ID != "" && ev.ID == cursor.ID {
							continue
						}
						if cfg.CompareIDs != nil && cursor.ID != "" && ev.ID != "" && cfg.CompareIDs(cursor.ID, ev.ID) > 0 {
							continue
						}
						if cfg.DetectGap != nil && cursor.ID != "" && ev.ID != "" && cfg.DetectGap(cursor.ID, ev.ID) {
							gap := &GapError{Requested: cursor.ID, Earliest: ev.ID}
							if cfg.OnGap == nil {
								body.Close()
								return gap
							}
							if err := cfg.OnGap(ctx, gap); err != nil {
								body.Close()
								return fmt.Errorf("recover event gap: %w", err)
							}
						}
						if err := handler(ctx, ev); err != nil {
							body.Close()
							return err
						}
						if ev.ID != "" {
							cursor = Cursor{ID: ev.ID}
							if err := c.Store.Commit(ctx, cursor); err != nil {
								body.Close()
								return fmt.Errorf("commit cursor %q: %w", ev.ID, err)
							}
						}
					}
				}
				if readErr != nil {
					if readErr != io.EOF {
						body.Close()
						if ctx.Err() != nil {
							return ctx.Err()
						}
						break
					}
					events, closeErr := parser.Close()
					if closeErr != nil {
						body.Close()
						return closeErr
					}
					for _, ev := range events {
						if ev.HasRetry {
							delay = ev.Retry
							if delay > cfg.MaxRetry {
								delay = cfg.MaxRetry
							}
						}
						if !ev.HasData && ev.Type == "" {
							continue
						}
						if ev.ID != "" && ev.ID == cursor.ID {
							continue
						}
						if cfg.CompareIDs != nil && cursor.ID != "" && ev.ID != "" && cfg.CompareIDs(cursor.ID, ev.ID) > 0 {
							continue
						}
						if cfg.DetectGap != nil && cursor.ID != "" && ev.ID != "" && cfg.DetectGap(cursor.ID, ev.ID) {
							gap := &GapError{Requested: cursor.ID, Earliest: ev.ID}
							if cfg.OnGap == nil {
								body.Close()
								return gap
							}
							if err := cfg.OnGap(ctx, gap); err != nil {
								body.Close()
								return fmt.Errorf("recover event gap: %w", err)
							}
						}
						if err := handler(ctx, ev); err != nil {
							body.Close()
							return err
						}
						if ev.ID != "" {
							cursor = Cursor{ID: ev.ID}
							if err := c.Store.Commit(ctx, cursor); err != nil {
								body.Close()
								return err
							}
						}
					}
					body.Close()
					break
				}
			}
		}
		reconnects++
		if cfg.MaxReconnects > 0 && reconnects >= cfg.MaxReconnects {
			return nil
		}
		if err := cfg.Sleep(ctx, delay); err != nil {
			return err
		}
		if delay < cfg.MaxRetry {
			delay *= 2
			if delay > cfg.MaxRetry {
				delay = cfg.MaxRetry
			}
		}
	}
}

// NumericIDOrder compares decimal numeric event IDs. It returns zero for
// nonnumeric IDs so callers can preserve opaque-ID semantics.
func NumericIDOrder(previous, next string) int {
	a, errA := strconv.ParseUint(previous, 10, 64)
	b, errB := strconv.ParseUint(next, 10, 64)
	if errA != nil || errB != nil {
		return 0
	}
	if a < b {
		return -1
	}
	if a > b {
		return 1
	}
	return 0
}

// NumericIDGap reports a missing decimal ID when next is more than one after previous.
func NumericIDGap(previous, next string) bool {
	a, errA := strconv.ParseUint(previous, 10, 64)
	b, errB := strconv.ParseUint(next, 10, 64)
	return errA == nil && errB == nil && b > a && b-a > 1
}
