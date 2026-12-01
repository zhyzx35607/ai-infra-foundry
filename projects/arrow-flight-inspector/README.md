# Arrow Flight Inspector

`flight-inspector` summarizes gRPC-framed Arrow Flight `FlightData` streams. It decodes bounded protobuf descriptors and IPC schema or record-batch framing, counts payload bytes, and reports application metadata lengths while discarding metadata values.

The default limits are 16 MiB per capture, 8 MiB per gRPC/Flight protobuf frame, and 64 KiB per metadata block. Compressed gRPC frames are rejected with a frame-specific diagnostic because the tool has no negotiated decompressor.

```sh
go run ./cmd/flight-inspector -direction server -json fixtures/valid.grpc
```

Fixture captures are checked in as hex to keep binary protocol samples reviewable. Decode one before running the CLI with `xxd -r -p fixtures/valid.grpc.hex > /tmp/valid.grpc`. The checked-in cases cover a valid schema/descriptor stream, a truncated gRPC frame, and malformed FlightData protobuf.

```sh
go test ./...
go vet ./...
```
