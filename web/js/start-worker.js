import init from "./worker.js";

// Work under way that fails is a promise's failure, which the page does not hear of; an error it
// does.
addEventListener("unhandledrejection", (event) => reportError(event.reason));

await init();
