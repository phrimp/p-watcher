// observe-server: the Go data-access server (docs/specs/system.md, "Go data-access server";
// docs/specs/server-go.md). `serve` (the default) runs it; `health` is the container's
// health check. Logs are JSON lines on stdout.
package main

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"os/signal"
	"syscall"
	"time"

	"observe/server/internal/api"
	"observe/server/internal/config"
	"observe/server/internal/db"
)

// shutdownGrace is how long requests in hand get to finish after SIGTERM.
const shutdownGrace = 20 * time.Second

func main() {
	log := slog.New(slog.NewJSONHandler(os.Stdout, nil))
	command := "serve"
	if len(os.Args) > 1 {
		command = os.Args[1]
	}
	var err error
	switch command {
	case "serve":
		err = serve(log)
	case "health":
		err = health()
	case "new-key":
		err = newKey(os.Stdout)
	default:
		err = fmt.Errorf("unknown command %q (serve, health, new-key)", command)
	}
	if err != nil {
		log.Error("observe-server failed", "command", command, "err", err)
		os.Exit(1)
	}
}

func serve(log *slog.Logger) error {
	cfg, err := config.FromEnv()
	if err != nil {
		return err
	}
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGTERM, os.Interrupt)
	defer stop()
	pool, err := db.Open(ctx, cfg.DatabaseURL, cfg.DBConns)
	if err != nil {
		return err
	}
	defer pool.Close()
	log.Info("observe-server settings", "config", cfg)
	if len(cfg.Access.Keys) == 0 {
		log.Warn("no API keys (OBSERVE_SERVER_API_KEYS): every data request is unauthorized; observe-server new-key makes one")
	}
	srv := &http.Server{
		Addr: cfg.Addr,
		Handler: api.New(pool, log, api.Options{
			Keys: cfg.Access.Keys, Origins: cfg.Access.Origins, TrustedProxies: cfg.Access.TrustedProxies,
			PerKeyPerMinute: cfg.Access.PerKeyPerMinute, PerAddressPerMinute: cfg.Access.PerAddressPerMinute,
			CacheTTL: cfg.Access.CacheTTL,
		}),
		ReadHeaderTimeout: 5 * time.Second,
		ReadTimeout:       10 * time.Second,
		WriteTimeout:      30 * time.Second,
		IdleTimeout:       60 * time.Second,
		ErrorLog:          slog.NewLogLogger(log.Handler(), slog.LevelWarn),
	}
	listener, err := net.Listen("tcp", cfg.Addr)
	if err != nil {
		return fmt.Errorf("listening on %s: %w", cfg.Addr, err)
	}
	served := make(chan error, 1)
	go func() { served <- srv.Serve(listener) }()
	log.Info("observe-server listening", "addr", listener.Addr().String())
	select {
	case err := <-served:
		return fmt.Errorf("serving: %w", err)
	case <-ctx.Done():
	}
	// A second signal now ends the process at once (the default handling again).
	stop()
	log.Info("stop signal received: finishing the requests in hand")
	shutdown, cancel := context.WithTimeout(context.Background(), shutdownGrace)
	defer cancel()
	if err := srv.Shutdown(shutdown); err != nil {
		return fmt.Errorf("shutting down: %w", err)
	}
	if err := <-served; !errors.Is(err, http.ErrServerClosed) {
		return fmt.Errorf("serving: %w", err)
	}
	log.Info("observe-server stopped")
	return nil
}

// health asks the running server's own /v1/health (exit 0 on 200).
func health() error {
	addr := config.Addr(os.Getenv)
	_, port, err := net.SplitHostPort(addr)
	if err != nil {
		return fmt.Errorf("OBSERVE_SERVER_ADDR %q: %w", addr, err)
	}
	client := http.Client{Timeout: 5 * time.Second}
	resp, err := client.Get("http://127.0.0.1:" + port + "/v1/health")
	if err != nil {
		return fmt.Errorf("asking /v1/health: %w", err)
	}
	// Closing a body already read can't lose anything: its error is safe to drop.
	defer func() { _ = resp.Body.Close() }()
	body, err := io.ReadAll(io.LimitReader(resp.Body, 4096))
	if err != nil {
		return fmt.Errorf("reading /v1/health: %w", err)
	}
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("/v1/health answered %d: %s", resp.StatusCode, body)
	}
	return nil
}

// newKey prints a new random API key, and the line for OBSERVE_SERVER_API_KEYS (its hash):
// the key goes to the client app, the hash to the server's environment.
func newKey(out io.Writer) error {
	var b [32]byte
	if _, err := rand.Read(b[:]); err != nil {
		return fmt.Errorf("no randomness for a key: %w", err)
	}
	key := base64.RawURLEncoding.EncodeToString(b[:])
	_, err := fmt.Fprintf(out, "key (give it to the app, keep it secret): %s\nOBSERVE_SERVER_API_KEYS entry: <app>=%s\n",
		key, api.HashKey(key))
	return err
}
