package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"

	"arrow-flight-inspector"
)

func main() {
	jsonOut := flag.Bool("json", false, "emit JSON summary")
	direction := flag.String("direction", "unknown", "stream direction label")
	flag.Parse()
	if flag.NArg() != 1 {
		fmt.Fprintln(os.Stderr, "usage: flight-inspector [-json] [-direction label] capture.grpc")
		os.Exit(2)
	}
	f, err := os.Open(flag.Arg(0))
	if err != nil {
		fail(err)
	}
	defer f.Close()
	s, err := flight.Inspect(f, *direction, flight.DefaultLimits())
	if err != nil {
		fail(err)
	}
	if *jsonOut {
		enc := json.NewEncoder(os.Stdout)
		enc.SetEscapeHTML(false)
		if err = enc.Encode(s); err != nil {
			fail(err)
		}
		return
	}
	fmt.Printf("direction: %s\nframes: %d\nschemas: %d\nschema fields: %d\nrecord batches: %d\nrecord batch rows: %d\npayload bytes: %d\nheader bytes: %d\nbody bytes: %d\nmetadata bytes: %d\nmetadata redacted: %t\n", s.Direction, s.Frames, s.Schemas, s.SchemaFields, s.RecordBatches, s.RecordBatchRows, s.PayloadBytes, s.HeaderBytes, s.BodyBytes, s.MetadataBytes, s.MetadataRedacted)
	for _, d := range s.Descriptors {
		fmt.Printf("descriptor: %s path=%v command_bytes=%d\n", d.Type, d.Path, d.CommandBytes)
	}
}
func fail(err error) { fmt.Fprintln(os.Stderr, "flight-inspector:", err); os.Exit(1) }
