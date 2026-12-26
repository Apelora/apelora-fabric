// SPDX-License-Identifier: AGPL-3.0-only
// In front of the two control plane processes of a lab run (scripts/test-cluster/ui-e2e.sh): the
// websocket of a terminal goes to the second and everything else to the first, so that every
// terminal is asked for in one process and served by the other.
//   node tests/lab/two-processes.mjs <listen port> <first host:port> <second host:port>
import { connect, createServer } from "node:net";
import process from "node:process";

const [port, first, second] = process.argv.slice(2);

createServer((client) => {
  client.on("error", () => client.destroy());
  // The request line decides. The screens' development server opens a connection per request.
  client.once("data", (head) => {
    const line = head.toString("latin1").split("\r\n", 1)[0];
    const terminal = line.startsWith("GET /api/v1/remote-sessions/connect");
    const [host, to] = (terminal ? second : first).split(":");
    const server = connect(Number(to), host, () => {
      if (terminal) process.stdout.write("terminal to the second process\n");
      server.write(head);
      client.pipe(server).pipe(client);
    });
    server.on("error", () => client.destroy());
    client.on("close", () => server.destroy());
    server.on("close", () => client.destroy());
  });
}).listen(Number(port), "127.0.0.1");
