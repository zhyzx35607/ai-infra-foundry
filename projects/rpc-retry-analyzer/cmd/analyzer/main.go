package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"
	"os"

	"rpc-retry-analyzer"
)

type errorRecord struct {
	Error string `json:"error"`
}

func main() {
	if err := run(os.Stdin, os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run(input io.Reader, output io.Writer) error {
	scanner := bufio.NewScanner(input)
	scanner.Buffer(make([]byte, 4096), 4*1024*1024)
	writer := bufio.NewWriter(output)
	defer writer.Flush()
	line := 0
	for scanner.Scan() {
		line++
		var policy analyzer.Policy
		decoderErr := json.Unmarshal(scanner.Bytes(), &policy)
		var value any
		if decoderErr == nil {
			value, decoderErr = analyzer.Analyze(policy)
		}
		if decoderErr != nil {
			value = errorRecord{Error: decoderErr.Error()}
		}
		encoded, err := json.Marshal(value)
		if err != nil {
			return fmt.Errorf("line %d: encode result: %w", line, err)
		}
		if _, err := writer.Write(append(encoded, '\n')); err != nil {
			return fmt.Errorf("line %d: write result: %w", line, err)
		}
	}
	if err := scanner.Err(); err != nil {
		return fmt.Errorf("read input: %w", err)
	}
	return writer.Flush()
}
