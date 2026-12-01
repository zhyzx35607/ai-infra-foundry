package flight

import (
	"fmt"
	"io"
)

type StreamSummary struct {
	Direction        string       `json:"direction"`
	Frames           int          `json:"frames"`
	Descriptors      []Descriptor `json:"descriptors,omitempty"`
	Schemas          int          `json:"schemas"`
	SchemaFields     int          `json:"schema_fields"`
	RecordBatches    int          `json:"record_batches"`
	RecordBatchRows  int64        `json:"record_batch_rows"`
	PayloadBytes     int64        `json:"payload_bytes"`
	HeaderBytes      int64        `json:"header_bytes"`
	BodyBytes        int64        `json:"body_bytes"`
	MetadataBytes    int64        `json:"metadata_bytes"`
	MetadataRedacted bool         `json:"metadata_redacted"`
}

func Inspect(r io.Reader, direction string, l Limits) (StreamSummary, error) {
	s := StreamSummary{Direction: direction}
	frames, e := ReadFrames(r, l)
	if e != nil {
		return s, e
	}
	s.Frames = len(frames)
	for i, f := range frames {
		if f.Compressed {
			return s, fmt.Errorf("frame %d is compressed and cannot be decoded without gRPC decompression", i)
		}
		x, err := ParseFlightData(f.Payload, l)
		if err != nil {
			return s, fmt.Errorf("frame %d malformed FlightData: %w", i, err)
		}
		s.PayloadBytes += int64(len(f.Payload))
		s.HeaderBytes += int64(x.DataHeaderBytes)
		s.BodyBytes += int64(x.DataBodyBytes)
		s.MetadataBytes += int64(x.AppMetadataBytes)
		s.MetadataRedacted = s.MetadataRedacted || x.RedactedMetadata
		if x.Descriptor != nil {
			s.Descriptors = append(s.Descriptors, *x.Descriptor)
		}
		if x.IPC != nil {
			switch x.IPC.Kind {
			case "schema":
				s.Schemas++
				s.SchemaFields += x.IPC.SchemaFields
			case "record_batch":
				s.RecordBatches++
				s.RecordBatchRows += x.IPC.RecordBatchLength
			}
		}
	}
	return s, nil
}
