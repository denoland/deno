#!/bin/sh
# Stands in for the jsr binary: prints the arguments it was run with.
echo "jsr $*"
if [ -n "$DENO_CERT" ]; then echo "DENO_CERT=$DENO_CERT"; fi
exit "${FAKE_JSR_EXIT_CODE:-0}"
