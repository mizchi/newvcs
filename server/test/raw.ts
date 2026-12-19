// A request through node's own client, for what `fetch` cannot send: a body sent slowly, or a
// length it does not have. Over https where the address says https: run against a deployment,
// these requests bear the server's own key, and before they went over plain http whatever the
// address said.

import { request as httpRequest, type ClientRequest, type IncomingMessage, type RequestOptions } from "node:http";
import { request as httpsRequest } from "node:https";

export function rawRequest(url: URL, options: RequestOptions, answer: (response: IncomingMessage) => void): ClientRequest {
  const send = url.protocol === "https:" ? httpsRequest : url.protocol === "http:" ? httpRequest : undefined;
  if (send === undefined) throw new Error(`${url.protocol} is neither http nor https`);
  return send({ ...options, host: url.hostname, port: url.port || undefined, path: url.pathname + url.search }, answer);
}
