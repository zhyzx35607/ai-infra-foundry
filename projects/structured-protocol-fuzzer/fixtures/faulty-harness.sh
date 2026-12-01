#!/bin/sh
while IFS= read -r request; do
  case "$request" in
    HELLO*) printf 'WELCOME\n' ;;
    AUTH*) printf 'AUTH_OK\n' ;;
    PING*) exit 23 ;;
    PING) printf 'PONG\n' ;;
    *) exit 23 ;;
  esac
done
