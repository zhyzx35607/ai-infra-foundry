package main

import (
	"errors"
	"fmt"
	"os"
)

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, "ringreduce:", err)
		os.Exit(1)
	}
}

func run(args []string) error {
	if len(args) == 0 {
		return errors.New("usage: ringreduce <verify|worker> [flags]")
	}
	switch args[0] {
	case "verify":
		return runVerify(args[1:])
	case "worker":
		return runWorker(args[1:])
	default:
		return fmt.Errorf("unknown subcommand %q, want verify or worker", args[0])
	}
}
