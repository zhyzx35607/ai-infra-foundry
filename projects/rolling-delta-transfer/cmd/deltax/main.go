package main

import (
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"

	delta "rolling-delta-transfer"
)

const usage = `Usage: deltax <command> [options]

Commands:
  signature  SOURCE SIGNATURES   Generate block signatures for SOURCE
  delta      SIGNATURES TARGET PATCH
                                Encode TARGET against existing signatures
  apply      BASE PATCH OUTPUT  Apply PATCH to BASE, atomically replacing OUTPUT

Run "deltax <command> -h" for command options.
`

func main() {
	if err := run(os.Args[1:]); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return
		}
		fmt.Fprintln(os.Stderr, "deltax:", err)
		os.Exit(2)
	}
}

func run(args []string) error {
	if len(args) == 0 || args[0] == "-h" || args[0] == "--help" || args[0] == "help" {
		fmt.Fprint(os.Stdout, usage)
		return nil
	}
	switch args[0] {
	case "signature":
		return runSignature(args[1:])
	case "delta":
		return runDelta(args[1:])
	case "apply":
		return runApply(args[1:])
	default:
		return fmt.Errorf("unknown command %q\n%s", args[0], usage)
	}
}

func runSignature(args []string) error {
	fs := flag.NewFlagSet("signature", flag.ContinueOnError)
	fs.SetOutput(os.Stderr)
	blockSize := fs.Uint("block-size", 64*1024, "signature block size in bytes")
	fs.Usage = func() {
		fmt.Fprintln(fs.Output(), "Usage: deltax signature [--block-size BYTES] SOURCE SIGNATURES")
		fs.PrintDefaults()
	}
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() != 2 {
		fs.Usage()
		return errors.New("signature requires SOURCE and SIGNATURES paths")
	}
	sourcePath, signaturesPath := fs.Arg(0), fs.Arg(1)
	if *blockSize == 0 || uint64(*blockSize) > uint64(^uint32(0)) {
		return errors.New("block size must be between 1 and 4294967295 bytes")
	}
	if err := ensureDistinct(signaturesPath, sourcePath); err != nil {
		return err
	}
	source, err := os.Open(sourcePath)
	if err != nil {
		return fmt.Errorf("open source: %w", err)
	}
	set, generateErr := delta.GenerateSignatures(source, uint32(*blockSize))
	closeErr := source.Close()
	if generateErr != nil {
		return fmt.Errorf("generate signatures: %w", generateErr)
	}
	if closeErr != nil {
		return fmt.Errorf("close source: %w", closeErr)
	}
	out, err := os.Create(signaturesPath)
	if err != nil {
		return fmt.Errorf("create signatures: %w", err)
	}
	writeErr := delta.WriteSignatures(out, set)
	closeErr = out.Close()
	if writeErr != nil {
		return fmt.Errorf("write signatures: %w", writeErr)
	}
	if closeErr != nil {
		return fmt.Errorf("close signatures: %w", closeErr)
	}
	fmt.Fprintf(os.Stderr, "signed %d bytes in %d blocks (block size %d)\n", set.SourceSize, len(set.Blocks), set.BlockSize)
	return nil
}

func runDelta(args []string) error {
	fs := flag.NewFlagSet("delta", flag.ContinueOnError)
	fs.SetOutput(os.Stderr)
	maxSignatureMemory := fs.Uint64("max-signature-memory", 256*1024*1024, "maximum signature/index memory in bytes")
	maxInstructionBytes := fs.Uint("max-instruction-bytes", 1024*1024, "maximum literal instruction size in bytes")
	fs.Usage = func() {
		fmt.Fprintln(fs.Output(), "Usage: deltax delta [--max-signature-memory BYTES] [--max-instruction-bytes BYTES] SIGNATURES TARGET PATCH")
		fs.PrintDefaults()
	}
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() != 3 {
		fs.Usage()
		return errors.New("delta requires SIGNATURES, TARGET, and PATCH paths")
	}
	signaturesPath, targetPath, patchPath := fs.Arg(0), fs.Arg(1), fs.Arg(2)
	if *maxInstructionBytes == 0 || uint64(*maxInstructionBytes) > uint64(^uint32(0)) {
		return errors.New("maximum instruction size must be between 1 and 4294967295 bytes")
	}
	if err := ensureDistinct(patchPath, signaturesPath, targetPath); err != nil {
		return err
	}
	sigFile, err := os.Open(signaturesPath)
	if err != nil {
		return fmt.Errorf("open signatures: %w", err)
	}
	set, readErr := delta.ReadSignatures(sigFile, *maxSignatureMemory)
	closeErr := sigFile.Close()
	if readErr != nil {
		return fmt.Errorf("read signatures: %w", readErr)
	}
	if closeErr != nil {
		return fmt.Errorf("close signatures: %w", closeErr)
	}
	target, err := os.Open(targetPath)
	if err != nil {
		return fmt.Errorf("open target: %w", err)
	}
	patchFile, err := os.Create(patchPath)
	if err != nil {
		target.Close()
		return fmt.Errorf("create patch: %w", err)
	}
	stats, encodeErr := delta.EncodeDelta(set, target, patchFile, delta.EncodeOptions{
		MaxSignatureMemory:  *maxSignatureMemory,
		MaxInstructionBytes: uint32(*maxInstructionBytes),
	})
	targetCloseErr := target.Close()
	patchCloseErr := patchFile.Close()
	if encodeErr != nil {
		return fmt.Errorf("encode delta: %w", encodeErr)
	}
	if targetCloseErr != nil {
		return fmt.Errorf("close target: %w", targetCloseErr)
	}
	if patchCloseErr != nil {
		return fmt.Errorf("close patch: %w", patchCloseErr)
	}
	fmt.Fprintf(os.Stderr, "delta: copied %d bytes, literal %d bytes\n", stats.CopiedBytes, stats.LiteralBytes)
	return nil
}

func runApply(args []string) error {
	fs := flag.NewFlagSet("apply", flag.ContinueOnError)
	fs.SetOutput(os.Stderr)
	maxOutputBytes := fs.Uint64("max-output-bytes", 1<<40, "maximum reconstructed output size in bytes")
	fs.Usage = func() {
		fmt.Fprintln(fs.Output(), "Usage: deltax apply [--max-output-bytes BYTES] BASE PATCH OUTPUT")
		fs.PrintDefaults()
	}
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() != 3 {
		fs.Usage()
		return errors.New("apply requires BASE, PATCH, and OUTPUT paths")
	}
	basePath, patchPath, outputPath := fs.Arg(0), fs.Arg(1), fs.Arg(2)
	if err := ensureDistinct(outputPath, basePath, patchPath); err != nil {
		return err
	}
	base, err := os.Open(basePath)
	if err != nil {
		return fmt.Errorf("open base: %w", err)
	}
	patch, err := os.Open(patchPath)
	if err != nil {
		base.Close()
		return fmt.Errorf("open patch: %w", err)
	}
	applyErr := delta.ApplyPatch(base, patch, outputPath, delta.ApplyOptions{MaxOutputBytes: *maxOutputBytes})
	baseCloseErr := base.Close()
	patchCloseErr := patch.Close()
	if applyErr != nil {
		return fmt.Errorf("apply patch: %w", applyErr)
	}
	if baseCloseErr != nil {
		return fmt.Errorf("close base: %w", baseCloseErr)
	}
	if patchCloseErr != nil {
		return fmt.Errorf("close patch: %w", patchCloseErr)
	}
	return nil
}

// ensureDistinct prevents a command from truncating or atomically replacing one
// of its own inputs. It checks both resolved file identity and normalized paths.
func ensureDistinct(output string, inputs ...string) error {
	outputAbs, err := filepath.Abs(output)
	if err != nil {
		return fmt.Errorf("resolve output path: %w", err)
	}
	for _, input := range inputs {
		inputAbs, err := filepath.Abs(input)
		if err != nil {
			return fmt.Errorf("resolve input path: %w", err)
		}
		if filepath.Clean(outputAbs) == filepath.Clean(inputAbs) {
			return fmt.Errorf("output path %q must differ from input %q", output, input)
		}
		outInfo, outErr := os.Stat(output)
		inInfo, inErr := os.Stat(input)
		if outErr == nil && inErr == nil && os.SameFile(outInfo, inInfo) {
			return fmt.Errorf("output path %q refers to input %q", output, input)
		}
		if outErr != nil && !errors.Is(outErr, os.ErrNotExist) {
			return fmt.Errorf("stat output: %w", outErr)
		}
		if inErr != nil && !errors.Is(inErr, os.ErrNotExist) {
			return fmt.Errorf("stat input: %w", inErr)
		}
	}
	return nil
}
