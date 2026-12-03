package delta

import (
	"bytes"
	"encoding/binary"
	"os"
	"path/filepath"
	"testing"
)

func TestSignatureRoundTripAndShiftedPartialMatch(t *testing.T) {
	base := []byte("abcdefghijk") // block size four leaves a three-byte signature.
	set, err := GenerateSignatures(bytes.NewReader(base), 4)
	if err != nil {
		t.Fatal(err)
	}
	var encodedSignatures bytes.Buffer
	if err := WriteSignatures(&encodedSignatures, set); err != nil {
		t.Fatal(err)
	}
	decoded, err := ReadSignatures(bytes.NewReader(encodedSignatures.Bytes()), SignatureMemoryEstimate(3))
	if err != nil {
		t.Fatal(err)
	}
	if len(decoded.Blocks) != 3 || decoded.Blocks[2].Length != 3 {
		t.Fatalf("partial block signature not preserved: %+v", decoded.Blocks)
	}

	// The partial source block occurs before the final byte sequence here, so
	// matching it exercises the encoder's short-prefix rolling path.
	target := []byte("QQijkXXabcd")
	var patch bytes.Buffer
	stats, err := EncodeDelta(decoded, bytes.NewReader(target), &patch, EncodeOptions{MaxInstructionBytes: 8})
	if err != nil {
		t.Fatal(err)
	}
	if stats.CopiedBytes != 7 || stats.LiteralBytes != 4 {
		t.Fatalf("unexpected transfer split: copied=%d literal=%d", stats.CopiedBytes, stats.LiteralBytes)
	}
	destination := filepath.Join(testTempDir(t), "result.bin")
	if err := ApplyPatch(bytes.NewReader(base), bytes.NewReader(patch.Bytes()), destination, ApplyOptions{MaxOutputBytes: 64}); err != nil {
		t.Fatal(err)
	}
	got, err := os.ReadFile(destination)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, target) {
		t.Fatalf("reconstructed target differs: got %q want %q", got, target)
	}
}

func TestPatchRejectsWrongBaseAndCorruptionAtomically(t *testing.T) {
	base := []byte("source data with reusable blocks")
	target := []byte("source data changed with reusable blocks!")
	set, err := GenerateSignatures(bytes.NewReader(base), 7)
	if err != nil {
		t.Fatal(err)
	}
	var patch bytes.Buffer
	if _, err := EncodeDelta(set, bytes.NewReader(target), &patch, EncodeOptions{}); err != nil {
		t.Fatal(err)
	}
	destination := filepath.Join(testTempDir(t), "existing.bin")
	const sentinel = "keep this file on failure"
	if err := os.WriteFile(destination, []byte(sentinel), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := ApplyPatch(bytes.NewReader([]byte("wrong base")), bytes.NewReader(patch.Bytes()), destination, ApplyOptions{}); err == nil {
		t.Fatal("wrong base was accepted")
	}
	assertFileContents(t, destination, sentinel)
	if err := ApplyPatch(bytes.NewReader(base), bytes.NewReader(patch.Bytes()), destination, ApplyOptions{MaxOutputBytes: uint64(len(target) - 1)}); err == nil {
		t.Fatal("output limit was ignored")
	}
	assertFileContents(t, destination, sentinel)

	badRange := append([]byte(nil), patch.Bytes()...)
	const instructionStart = 8 + 2 + 8 + 32 + 4
	if badRange[instructionStart] != opCopy {
		t.Fatalf("expected first instruction to copy, got opcode %d", badRange[instructionStart])
	}
	binary.BigEndian.PutUint64(badRange[instructionStart+1:instructionStart+9], ^uint64(0))
	if err := ApplyPatch(bytes.NewReader(base), bytes.NewReader(badRange), destination, ApplyOptions{}); err == nil {
		t.Fatal("out-of-range copy was accepted")
	}
	assertFileContents(t, destination, sentinel)

	corrupted := append([]byte(nil), patch.Bytes()...)
	corrupted[len(corrupted)-1] ^= 0x80
	if err := ApplyPatch(bytes.NewReader(base), bytes.NewReader(corrupted), destination, ApplyOptions{}); err == nil {
		t.Fatal("corrupted patch was accepted")
	}
	assertFileContents(t, destination, sentinel)
	if _, err := EncodeDelta(set, bytes.NewReader(target), &bytes.Buffer{}, EncodeOptions{MaxSignatureMemory: 1}); err == nil {
		t.Fatal("signature memory limit was ignored")
	}
}

func assertFileContents(t *testing.T, path, want string) {
	t.Helper()
	got, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != want {
		t.Fatalf("file changed on failed apply: got %q want %q", got, want)
	}
}

func testTempDir(t *testing.T) string {
	t.Helper()
	dir, err := os.MkdirTemp(".", ".deltatest-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	return dir
}
