package main

import (
	"log"
	"net/http"
	mux "token-stream-mux"
)

func main() {
	server := http.NewServeMux()
	server.Handle("/events", mux.DemoHandler())
	log.Fatal(http.ListenAndServe(":8080", server))
}
