package flight

import (
	"encoding/binary"
	"errors"
	"fmt"
	"io"
)

// Limits bound both wire parsing and retained metadata.
type Limits struct {
	MaxCaptureBytes  int
	MaxFrameBytes    int
	MaxMetadataBytes int
}

func DefaultLimits() Limits {
	return Limits{MaxCaptureBytes: 16 << 20, MaxFrameBytes: 8 << 20, MaxMetadataBytes: 64 << 10}
}

type Field struct {
	Number int
	Wire   int
	Bytes  []byte
	Varint uint64
}

func fields(b []byte, max int) ([]Field, error) {
	if len(b) > max {
		return nil, fmt.Errorf("message exceeds limit (%d > %d)", len(b), max)
	}
	var out []Field
	for len(b) > 0 {
		key, n := binary.Uvarint(b)
		if n <= 0 {
			return nil, errors.New("malformed protobuf field key")
		}
		if key>>3 == 0 || key>>3 > (1<<29)-1 {
			return nil, errors.New("invalid protobuf field number")
		}
		b = b[n:]
		f := Field{Number: int(key >> 3), Wire: int(key & 7)}
		switch f.Wire {
		case 0:
			v, n := binary.Uvarint(b)
			if n <= 0 {
				return nil, errors.New("malformed protobuf varint")
			}
			f.Varint = v
			b = b[n:]
		case 1:
			if len(b) < 8 {
				return nil, io.ErrUnexpectedEOF
			}
			f.Bytes = b[:8]
			b = b[8:]
		case 2:
			size, n := binary.Uvarint(b)
			if n <= 0 {
				return nil, errors.New("malformed protobuf length")
			}
			b = b[n:]
			if size > uint64(len(b)) {
				return nil, io.ErrUnexpectedEOF
			}
			f.Bytes = b[:int(size)]
			b = b[int(size):]
		case 5:
			if len(b) < 4 {
				return nil, io.ErrUnexpectedEOF
			}
			f.Bytes = b[:4]
			b = b[4:]
		default:
			return nil, fmt.Errorf("unsupported protobuf wire type %d", f.Wire)
		}
		out = append(out, f)
	}
	return out, nil
}

type Descriptor struct {
	Type         string   `json:"type,omitempty"`
	Path         []string `json:"path,omitempty"`
	CommandBytes int      `json:"command_bytes,omitempty"`
}
type Ticket struct {
	Bytes int `json:"bytes"`
}
type FlightInfo struct {
	SchemaBytes   int        `json:"schema_bytes,omitempty"`
	Descriptor    Descriptor `json:"descriptor,omitempty"`
	EndpointCount int        `json:"endpoint_count"`
	TotalRecords  int64      `json:"total_records,omitempty"`
	TotalBytes    int64      `json:"total_bytes,omitempty"`
}
type FlightData struct {
	Descriptor       *Descriptor `json:"descriptor,omitempty"`
	DataHeaderBytes  int         `json:"data_header_bytes"`
	DataBodyBytes    int         `json:"data_body_bytes"`
	AppMetadataBytes int         `json:"app_metadata_bytes"`
	RedactedMetadata bool        `json:"metadata_redacted"`
	IPC              *IPCMessage `json:"ipc,omitempty"`
}
type IPCMessage struct {
	Kind              string `json:"kind"`
	MetadataBytes     int    `json:"metadata_bytes"`
	BodyBytes         int    `json:"body_bytes"`
	SchemaFields      int    `json:"schema_fields,omitempty"`
	RecordBatchLength int64  `json:"record_batch_length,omitempty"`
}

// Command reports the size of an opaque Flight command.
type Command struct {
	Bytes int `json:"bytes"`
}

// PutResult reports the size of the opaque upload ticket.
type PutResult struct {
	TicketBytes int `json:"ticket_bytes"`
}

// Action reports an action type and opaque body size.
type Action struct {
	Type      string `json:"type,omitempty"`
	BodyBytes int    `json:"body_bytes"`
}

// Result reports the size of an opaque action result body.
type Result struct {
	BodyBytes int `json:"body_bytes"`
}

func ParseCommand(b []byte, l Limits) (Command, error) {
	fs, e := fields(b, l.MaxFrameBytes)
	if e != nil {
		return Command{}, e
	}
	var x Command
	for _, f := range fs {
		if f.Number == 1 {
			if f.Wire != 2 {
				return x, errors.New("command has wrong wire type")
			}
			x.Bytes = len(f.Bytes)
		}
	}
	return x, nil
}
func ParsePutResult(b []byte, l Limits) (PutResult, error) {
	fs, e := fields(b, l.MaxFrameBytes)
	if e != nil {
		return PutResult{}, e
	}
	var x PutResult
	for _, f := range fs {
		if f.Number == 1 {
			if f.Wire != 2 {
				return x, errors.New("PutResult ticket has wrong wire type")
			}
			x.TicketBytes = len(f.Bytes)
		}
	}
	return x, nil
}
func ParseAction(b []byte, l Limits) (Action, error) {
	fs, e := fields(b, l.MaxFrameBytes)
	if e != nil {
		return Action{}, e
	}
	var x Action
	for _, f := range fs {
		switch f.Number {
		case 1:
			if f.Wire != 2 {
				return x, errors.New("Action type has wrong wire type")
			}
			x.Type = string(f.Bytes)
		case 2:
			if f.Wire != 2 {
				return x, errors.New("Action body has wrong wire type")
			}
			x.BodyBytes = len(f.Bytes)
		}
	}
	return x, nil
}
func ParseResult(b []byte, l Limits) (Result, error) {
	fs, e := fields(b, l.MaxFrameBytes)
	if e != nil {
		return Result{}, e
	}
	var x Result
	for _, f := range fs {
		if f.Number == 1 {
			if f.Wire != 2 {
				return x, errors.New("Result body has wrong wire type")
			}
			x.BodyBytes = len(f.Bytes)
		}
	}
	return x, nil
}

func ParseDescriptor(b []byte, l Limits) (Descriptor, error) {
	fs, e := fields(b, l.MaxFrameBytes)
	if e != nil {
		return Descriptor{}, e
	}
	d := Descriptor{}
	for _, f := range fs {
		switch f.Number {
		case 1:
			if f.Wire != 2 {
				return d, errors.New("descriptor type has wrong wire type")
			}
			switch len(f.Bytes) {
			case 0:
				d.Type = "unknown"
			case 1:
				d.Type = "path"
			case 2:
				d.Type = "command"
			default:
				d.Type = fmt.Sprintf("unknown_%d", len(f.Bytes))
			}
		case 2:
			if f.Wire != 2 {
				return d, errors.New("descriptor path has wrong wire type")
			}
			p, err := fields(f.Bytes, l.MaxMetadataBytes)
			if err != nil {
				return d, fmt.Errorf("descriptor path: %w", err)
			}
			for _, part := range p {
				if part.Number == 1 {
					if part.Wire != 2 {
						return d, errors.New("descriptor path component has wrong wire type")
					}
					d.Path = append(d.Path, string(part.Bytes))
				}
			}
		case 3:
			if f.Wire != 2 {
				return d, errors.New("descriptor command has wrong wire type")
			}
			d.CommandBytes = len(f.Bytes)
		}
	}
	return d, nil
}

func ParseTicket(b []byte, l Limits) (Ticket, error) {
	fs, e := fields(b, l.MaxFrameBytes)
	if e != nil {
		return Ticket{}, e
	}
	t := Ticket{}
	for _, f := range fs {
		if f.Number == 1 {
			if f.Wire != 2 {
				return t, errors.New("ticket has wrong wire type")
			}
			t.Bytes = len(f.Bytes)
		}
	}
	return t, nil
}

func ParseFlightInfo(b []byte, l Limits) (FlightInfo, error) {
	fs, e := fields(b, l.MaxFrameBytes)
	if e != nil {
		return FlightInfo{}, e
	}
	var x FlightInfo
	for _, f := range fs {
		switch f.Number {
		case 1:
			if f.Wire != 2 {
				return x, errors.New("FlightInfo schema has wrong wire type")
			}
			x.SchemaBytes = len(f.Bytes)
		case 2:
			if f.Wire != 2 {
				return x, errors.New("FlightInfo descriptor has wrong wire type")
			}
			x.Descriptor, e = ParseDescriptor(f.Bytes, l)
			if e != nil {
				return x, e
			}
		case 3:
			if f.Wire != 2 {
				return x, errors.New("FlightInfo endpoint has wrong wire type")
			}
			x.EndpointCount++
		case 4:
			if f.Wire != 0 {
				return x, errors.New("FlightInfo total_records has wrong wire type")
			}
			x.TotalRecords = int64(f.Varint)
		case 5:
			if f.Wire != 0 {
				return x, errors.New("FlightInfo total_bytes has wrong wire type")
			}
			x.TotalBytes = int64(f.Varint)
		}
	}
	return x, nil
}

// ParseFlightData decodes FlightData fields, omitting application metadata contents.
func ParseFlightData(b []byte, l Limits) (FlightData, error) {
	fs, e := fields(b, l.MaxFrameBytes)
	if e != nil {
		return FlightData{}, e
	}
	var x FlightData
	for _, f := range fs {
		switch f.Number {
		case 1:
			if f.Wire != 2 {
				return x, errors.New("FlightData descriptor has wrong wire type")
			}
			d, err := ParseDescriptor(f.Bytes, l)
			if err != nil {
				return x, err
			}
			x.Descriptor = &d
		case 2:
			if f.Wire != 2 {
				return x, errors.New("FlightData header has wrong wire type")
			}
			x.DataHeaderBytes = len(f.Bytes)
		case 3:
			if f.Wire != 2 {
				return x, errors.New("FlightData body has wrong wire type")
			}
			x.DataBodyBytes = len(f.Bytes)
		case 4:
			if f.Wire != 2 {
				return x, errors.New("FlightData app_metadata has wrong wire type")
			}
			if len(f.Bytes) > l.MaxMetadataBytes {
				return x, fmt.Errorf("application metadata exceeds limit (%d > %d)", len(f.Bytes), l.MaxMetadataBytes)
			}
			x.AppMetadataBytes = len(f.Bytes)
			x.RedactedMetadata = len(f.Bytes) > 0
		}
	}
	if x.DataHeaderBytes > 0 {
		header := boundedHeaderFromFlight(b, l)
		ipc, err := ParseIPCMessage(header, l)
		if err != nil {
			return x, fmt.Errorf("malformed Arrow IPC data_header: %w", err)
		}
		x.IPC = &ipc
	}
	return x, nil
}

// FlightData's data_header is field 2. Re-extract it with the ordinary bounded decoder.
func boundedHeaderFromFlight(b []byte, l Limits) []byte {
	fs, e := fields(b, l.MaxFrameBytes)
	if e != nil {
		return nil
	}
	for _, f := range fs {
		if f.Number == 2 {
			return f.Bytes
		}
	}
	return nil
}
