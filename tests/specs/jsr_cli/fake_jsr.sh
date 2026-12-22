#!/bin/sh
# Stands in for the jsr binary: prints the arguments it was run with.
echo "jsr $*"
if [ -n "$DENO_CERT" ]; then echo "DENO_CERT=$DENO_CERT"; fi
if [ -n "$JSR_TOKEN" ]; then echo "JSR_TOKEN=$JSR_TOKEN"; fi
exit "${FAKE_JSR_EXIT_CODE:-0}"
