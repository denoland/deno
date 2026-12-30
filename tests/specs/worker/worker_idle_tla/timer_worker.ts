await new Promise((resolve) => setTimeout(resolve, 50));
console.log("worker-timer-done");
self.close();
