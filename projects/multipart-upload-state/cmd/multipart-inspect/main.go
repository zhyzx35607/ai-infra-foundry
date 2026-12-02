package main

import (
	"flag"
	"fmt"
	"os"
	"sort"

	multipart "github.com/zhyzx35607/ai-infra-foundry/projects/multipart-upload-state"
)

func main() {
	input := flag.String("input", "-", "JSONL event stream, or - for stdin")
	flag.Parse()
	var f *os.File
	var err error
	if *input == "-" {
		f = os.Stdin
	} else {
		f, err = os.Open(*input)
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(2)
		}
		defer f.Close()
	}
	s := multipart.Replay(f)
	ids := make([]string, 0, len(s.Uploads))
	for id := range s.Uploads {
		ids = append(ids, id)
	}
	sort.Strings(ids)
	fmt.Printf("snapshot_sha256 %s\n", s.Hash())
	for _, id := range ids {
		u := s.Uploads[id]
		if u.Status == multipart.UploadOpen || u.Status == multipart.UploadCompleting {
			fmt.Printf("incomplete upload=%s status=%s parts=%d expires_at=%d\n", id, u.Status, len(u.Parts), u.ExpiresAt)
		}
	}
	for _, c := range s.Conflicts {
		fmt.Println("conflict", c)
	}
	for _, e := range s.Errors {
		fmt.Println("transition_error", e)
	}
}
