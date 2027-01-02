// Command agora-load runs a disposable in-process relay trial.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"
	"os/signal"
	"path/filepath"

	"github.com/iterion-cloud/agora/relay"
	"github.com/iterion-cloud/agora/relay/internal/loadtest"
)

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run() (err error) {
	var c loadtest.Config
	backend := flag.String("store", "memory", "memory or a disposable file")
	flag.IntVar(&c.Devices, "devices", 100, "device count (1–10000)")
	flag.IntVar(&c.Team, "team", 10, "devices per team, must divide devices")
	flag.IntVar(&c.Global, "global", 1, "percent of notes for everyone")
	flag.IntVar(&c.Rate, "rate", 100, "total notes/s, zero for idle")
	flag.IntVar(&c.Bytes, "payload-bytes", 1024, "opaque bytes per note")
	flag.IntVar(&c.Writers, "writers", 4, "parallel append workers")
	flag.IntVar(&c.Queue, "queue", 0, "queued writes (1–65536, zero for twice -writers)")
	flag.BoolVar(&c.Backpressure, "backpressure", false, "wait for a writer slot without moving scheduled arrivals")
	flag.BoolVar(&c.NoReaders, "no-readers", false, "keep all devices and access lists but skip waits and reads")
	flag.BoolVar(&c.Stagger, "stagger", false, "spread reader starts across the first second of warmup")
	flag.Uint64Var(&c.Seed, "seed", 1, "seed for author selection")
	flag.IntVar(&c.Warmup, "warmup", 0, "seconds of traffic before measurement")
	flag.IntVar(&c.Seconds, "seconds", 5, "seconds of measured traffic")
	flag.IntVar(&c.Drain, "drain", 5, "extra seconds to finish deliveries")
	flag.IntVar(&c.Pause, "pause", 0, "seconds before 10% of readers start (without warmup)")
	flag.Parse()
	if flag.NArg() != 0 {
		return errors.New("unexpected argument, use -help for options")
	}
	var store *relay.MemoryStore
	switch *backend {
	case "memory":
		store = relay.NewMemoryStore()
	case "file":
		var dir string
		dir, err = os.MkdirTemp("", "agora-load-")
		if err != nil {
			return errors.New("cannot create temporary directory")
		}
		defer func() {
			if os.RemoveAll(dir) != nil {
				err = errors.New("cannot remove disposable journal")
			}
		}()
		store, err = relay.OpenFile(filepath.Join(dir, "journal"))
		if err != nil {
			return errors.New("cannot open disposable journal")
		}
	default:
		return errors.New("choose -store memory or -store file")
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()
	report, err := loadtest.Run(ctx, c, store)
	if store.Close() != nil {
		return errors.New("cannot close disposable store")
	}
	if report.Relays != 0 {
		if json.NewEncoder(os.Stdout).Encode(struct {
			Store string `json:"store"`
			loadtest.Report
		}{*backend, report}) != nil {
			return errors.New("cannot write report")
		}
	}
	return err
}
