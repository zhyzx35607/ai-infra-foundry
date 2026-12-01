package swarm

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math/rand"
	"net"
	"sync"
	"sync/atomic"
	"time"
)

type wireMessage struct {
	Type    string   `json:"type"`
	From    string   `json:"from,omitempty"`
	Target  string   `json:"target,omitempty"`
	Nonce   uint64   `json:"nonce,omitempty"`
	Members []Member `json:"members,omitempty"`
}

type Node struct {
	Table   *Table
	conn    *net.UDPConn
	config  Config
	ctx     context.Context
	cancel  context.CancelFunc
	wg      sync.WaitGroup
	seq     atomic.Uint64
	pending sync.Map // nonce -> chan struct{}
	rng     *rand.Rand
	rngMu   sync.Mutex
}

func Listen(id, address string, c Config) (*Node, error) {
	t, e := NewTable(id, address, c)
	if e != nil {
		return nil, e
	}
	return listenWithTable(t, c)
}
func listenWithTable(t *Table, c Config) (*Node, error) {
	c, e := c.normalized()
	if e != nil {
		return nil, e
	}
	a, e := net.ResolveUDPAddr("udp", t.Self().Address)
	if e != nil {
		return nil, e
	}
	conn, e := net.ListenUDP("udp", a)
	if e != nil {
		return nil, e
	}
	t.mu.Lock()
	self := t.members[t.self]
	self.Address = conn.LocalAddr().String()
	self.Changed = time.Now()
	t.members[t.self] = self
	t.enqueueLocked(self)
	t.mu.Unlock()
	ctx, cancel := context.WithCancel(context.Background())
	n := &Node{Table: t, conn: conn, config: c, ctx: ctx, cancel: cancel, rng: rand.New(rand.NewSource(time.Now().UnixNano()))}
	n.wg.Add(2)
	go n.readLoop()
	go n.probeLoop()
	return n, nil
}
func (n *Node) Addr() string { return n.conn.LocalAddr().String() }
func (n *Node) Join(m Member) error {
	if m.ID == n.Table.Self().ID {
		return nil
	}
	if err := n.send(m.Address, wireMessage{Type: "gossip", From: n.Table.Self().ID, Members: n.Table.Snapshot()}); err != nil {
		return err
	}
	n.Table.Apply(m)
	return nil
}
func (n *Node) Close() error {
	n.Table.Leave() // best effort final dissemination to known peers
	for _, m := range n.Table.Snapshot() {
		if m.ID != n.Table.Self().ID && m.State == Alive {
			_ = n.send(m.Address, wireMessage{Type: "gossip", From: n.Table.Self().ID, Members: []Member{n.Table.Self()}})
		}
	}
	n.cancel()
	err := n.conn.Close()
	n.wg.Wait()
	return err
}
func (n *Node) send(addr string, m wireMessage) error {
	b, e := json.Marshal(m)
	if e != nil {
		return e
	}
	if len(b) > n.config.MaxPacketBytes {
		return errors.New("message exceeds configured packet limit")
	}
	a, e := net.ResolveUDPAddr("udp", addr)
	if e != nil {
		return e
	}
	_, e = n.conn.WriteToUDP(b, a)
	return e
}
func (n *Node) readLoop() {
	defer n.wg.Done()
	buf := make([]byte, n.config.MaxPacketBytes+1)
	for {
		_ = n.conn.SetReadDeadline(time.Now().Add(250 * time.Millisecond))
		count, from, e := n.conn.ReadFromUDP(buf)
		if e != nil {
			if ne, ok := e.(net.Error); ok && ne.Timeout() {
				select {
				case <-n.ctx.Done():
					return
				default:
					continue
				}
			}
			select {
			case <-n.ctx.Done():
				return
			default:
				continue
			}
		}
		if count > n.config.MaxPacketBytes {
			n.invalid()
			continue
		}
		var m wireMessage
		if json.Unmarshal(buf[:count], &m) != nil {
			n.invalid()
			continue
		}
		n.handle(m, from)
	}
}
func (n *Node) invalid() { n.Table.mu.Lock(); n.Table.stats.InvalidMessages++; n.Table.mu.Unlock() }
func (n *Node) handle(m wireMessage, from *net.UDPAddr) {
	self := n.Table.Self()
	switch m.Type {
	case "ping":
		n.Table.mu.Lock()
		n.Table.stats.Acks++
		n.Table.mu.Unlock()
		_ = n.send(from.String(), wireMessage{Type: "ack", From: self.ID, Nonce: m.Nonce})
	case "ack":
		if ch, ok := n.pending.Load(m.Nonce); ok {
			select {
			case ch.(chan struct{}) <- struct{}{}:
			default:
			}
		}
	case "pingreq":
		target := n.lookup(m.Target)
		if target == nil {
			return
		}
		nonce := m.Nonce
		ch := make(chan struct{}, 1)
		n.pending.Store(nonce, ch)
		_ = n.send(target.Address, wireMessage{Type: "ping", From: self.ID, Nonce: nonce})
		timer := time.NewTimer(n.config.ProbeTimeout)
		defer timer.Stop()
		select {
		case <-ch:
			_ = n.send(from.String(), wireMessage{Type: "ack", From: target.ID, Nonce: nonce})
		case <-timer.C:
		}
		n.pending.Delete(nonce)
	case "gossip":
		if len(m.Members) > 256 {
			n.invalid()
			return
		}
		for _, member := range m.Members {
			n.Table.Apply(member)
		}
	default:
		n.invalid()
	}
}
func (n *Node) lookup(id string) *Member {
	for _, m := range n.Table.Snapshot() {
		if m.ID == id {
			return &m
		}
	}
	return nil
}
func (n *Node) probeLoop() {
	defer n.wg.Done()
	probe := time.NewTicker(n.config.ProbeInterval)
	gossip := time.NewTicker(n.config.GossipInterval)
	defer probe.Stop()
	defer gossip.Stop()
	for {
		select {
		case <-n.ctx.Done():
			return
		case <-probe.C:
			n.probeOne()
		case <-gossip.C:
			n.spread()
		}
	}
}
func (n *Node) probeOne() {
	peers := make([]Member, 0)
	for _, m := range n.Table.Snapshot() {
		if m.ID != n.Table.Self().ID && m.State == Alive {
			peers = append(peers, m)
		}
	}
	if len(peers) == 0 {
		return
	}
	n.rngMu.Lock()
	target := peers[n.rng.Intn(len(peers))]
	helpers := append([]Member(nil), peers...)
	n.rngMu.Unlock()
	nonce := n.seq.Add(1)
	ch := make(chan struct{}, 1)
	n.pending.Store(nonce, ch)
	_ = n.send(target.Address, wireMessage{Type: "ping", From: n.Table.Self().ID, Nonce: nonce})
	n.Table.mu.Lock()
	n.Table.stats.DirectProbes++
	n.Table.mu.Unlock()
	timer := time.NewTimer(n.config.ProbeTimeout)
	defer timer.Stop()
	select {
	case <-ch:
		n.pending.Delete(nonce)
		return
	case <-timer.C:
	}
	n.pending.Delete(nonce)
	checks := 0
	for _, h := range helpers {
		if h.ID == target.ID || h.ID == n.Table.Self().ID {
			continue
		}
		if checks >= n.config.IndirectChecks {
			break
		}
		checks++
		x := n.seq.Add(1)
		ack := make(chan struct{}, 1)
		n.pending.Store(x, ack)
		_ = n.send(h.Address, wireMessage{Type: "pingreq", From: n.Table.Self().ID, Target: target.ID, Nonce: x})
		n.Table.mu.Lock()
		n.Table.stats.IndirectProbes++
		n.Table.mu.Unlock()
		select {
		case <-ack:
			n.pending.Delete(x)
			return
		case <-time.After(n.config.ProbeTimeout):
			n.pending.Delete(x)
		}
	}
	_ = n.Table.MarkSuspect(target.ID)
	go func(id string, inc uint64) {
		time.Sleep(n.config.SuspicionTimeout)
		for _, m := range n.Table.Snapshot() {
			if m.ID == id && m.Incarnation == inc && m.State == Suspect {
				_ = n.Table.MarkDead(id)
			}
		}
	}(target.ID, target.Incarnation)
}
func (n *Node) spread() {
	updates := n.Table.DrainGossip(32)
	if len(updates) == 0 {
		return
	}
	peers := n.Table.Snapshot()
	for _, p := range peers {
		if p.ID == n.Table.Self().ID || p.State != Alive {
			continue
		}
		if err := n.send(p.Address, wireMessage{Type: "gossip", From: n.Table.Self().ID, Members: updates}); err != nil {
			_ = fmt.Errorf("gossip: %w", err)
		}
	}
}
