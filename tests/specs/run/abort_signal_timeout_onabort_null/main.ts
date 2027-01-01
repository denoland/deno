// Regression test: setting onabort to null removes the abort listener, so the
// AbortSignal.timeout() timer is unref'd and no longer keeps the event loop
// alive after the handler is cleared.
const signal = AbortSignal.timeout(600_000);
signal.onabort = () => {};
signal.onabort = null;
console.log("ok");
