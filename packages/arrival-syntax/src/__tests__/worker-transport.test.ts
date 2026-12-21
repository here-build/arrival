import { MessageChannel } from "node:worker_threads";
import { describe, expect, it } from "vitest";
import { connectSyntaxWorker } from "../client.js";
import { ArrivalSyntaxError } from "../errors.js";
import type { MessagePortLike } from "../rpc-protocol.js";
import { attachSyntaxSharedWorker, attachSyntaxWorker } from "../worker.js";

function asPortLike(port: import("node:worker_threads").MessagePort): MessagePortLike {
  return {
    postMessage: (msg) => port.postMessage(msg),
    addEventListener: (_type, listener) => {
      port.on("message", (data: unknown) => listener({ data }));
    },
    removeEventListener: (_type, listener) => {
      port.removeListener("message", listener as (...args: unknown[]) => void);
    },
    start: () => port.start(),
  };
}

describe("arrival-syntax Worker / SharedWorker RPC transport", () => {
  it("runs Rust/Wasm parseSexprs, lexScheme, and normalizePolyglotScheme over a Worker MessagePort", async () => {
    const channel = new MessageChannel();
    const detach = attachSyntaxWorker(asPortLike(channel.port1));
    const client = connectSyntaxWorker(asPortLike(channel.port2));

    try {
      const pong = await client.ping();
      expect(pong.ready).toBe(true);

      const forms = await client.parseSexprs(`(let [x 1 y 2] {:sum (+ x y)})`);
      const normalized = await client.normalizePolyglotScheme(forms);
      expect(normalized).toHaveLength(1);
      expect(await client.balanceSchemePrefix(`(define (f x) "hello`)).toBe(`(define (f x) "hello")`);

      await expect(client.parseSexprs(`(unclosed`)).rejects.toBeInstanceOf(ArrivalSyntaxError);
    } finally {
      client.dispose();
      detach();
      channel.port1.close();
      channel.port2.close();
    }
  });

  it("shares one Wasm instance across multiple clients connected to a SharedWorker scope", async () => {
    const connectListeners: Array<(e: { readonly ports: readonly MessagePortLike[] }) => void> = [];
    attachSyntaxSharedWorker({
      addEventListener: (_type, listener) => {
        connectListeners.push(listener);
      },
    });

    const ch1 = new MessageChannel();
    const ch2 = new MessageChannel();
    for (const l of connectListeners) {
      l({ ports: [asPortLike(ch1.port1)] });
      l({ ports: [asPortLike(ch2.port1)] });
    }

    const client1 = connectSyntaxWorker(asPortLike(ch1.port2));
    const client2 = connectSyntaxWorker(asPortLike(ch2.port2));

    try {
      const [a, b] = await Promise.all([client1.parseSexprs(`(+ 1 2)`), client2.parseSexprs(`(* 3 4)`)]);
      expect(a).toHaveLength(1);
      expect(b).toHaveLength(1);
    } finally {
      client1.dispose();
      client2.dispose();
      ch1.port1.close();
      ch1.port2.close();
      ch2.port1.close();
      ch2.port2.close();
    }
  });
});
