#!/usr/bin/env node
/**
 * Local Evolution API stand-in for the Slice 5 harness.
 *
 * Uses Node's built-in HTTP server so the suite runs without npm install.
 * Routes match the Evolution API v2 subset that evolution-rust already speaks,
 * plus a webhook ingest path used by the inbound burst measurement.
 *
 * Environment:
 *   BIND_ADDR   default 127.0.0.1:18081
 *   API_KEY     default bench-node-key
 */

"use strict";

const http = require("http");
const { URL } = require("url");

const bind = process.env.BIND_ADDR || "127.0.0.1:18081";
const apiKey = process.env.API_KEY || "bench-node-key";
const [host, portRaw] = bind.split(":");
const port = Number(portRaw || "18081");

/** @type {Map<string, {state: string, chats: any[], messages: Map<string, any[]>, inbound: number}>} */
const instances = new Map();
let inboundTotal = 0;
let sendSeq = 0;

function seedInstance(name) {
  if (instances.has(name)) {
    return instances.get(name);
  }
  const chatId = "5511999999999@s.whatsapp.net";
  const data = {
    state: "open",
    chats: [{ remoteJid: chatId, pushName: "Ada", unreadCount: 2 }],
    messages: new Map([
      [
        chatId,
        [
          {
            id: "msg-1",
            key: { remoteJid: chatId, fromMe: false, id: "msg-1" },
            message: { conversation: "hello" },
            fromMe: false,
            timestamp: 1710000000,
          },
        ],
      ],
    ]),
    inbound: 0,
  };
  instances.set(name, data);
  return data;
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    req.on("data", (chunk) => chunks.push(chunk));
    req.on("end", () => {
      const raw = Buffer.concat(chunks).toString("utf8");
      if (!raw) {
        resolve({});
        return;
      }
      try {
        resolve(JSON.parse(raw));
      } catch (err) {
        reject(err);
      }
    });
    req.on("error", reject);
  });
}

function send(res, status, body) {
  const payload = typeof body === "string" ? body : JSON.stringify(body);
  res.writeHead(status, {
    "content-type": "application/json",
    "content-length": Buffer.byteLength(payload),
  });
  res.end(payload);
}

function authorized(req) {
  const key = req.headers.apikey || req.headers["x-api-key"];
  return key === apiKey;
}

function instanceFrom(pathname, prefix) {
  if (!pathname.startsWith(prefix)) {
    return null;
  }
  return decodeURIComponent(pathname.slice(prefix.length));
}

const server = http.createServer(async (req, res) => {
  try {
    const url = new URL(req.url || "/", `http://${req.headers.host || "127.0.0.1"}`);
    const path = url.pathname;

    if (req.method === "GET" && (path === "/health" || path === "/")) {
      send(res, 200, { status: "ok", service: "evolution-api-node-baseline" });
      return;
    }

    if (req.method === "GET" && path === "/metrics") {
      send(res, 200, {
        instances: instances.size,
        inbound_total: inboundTotal,
      });
      return;
    }

    if (req.method === "POST" && path === "/instance/create") {
      if (!authorized(req)) {
        send(res, 401, { error: "unauthorized" });
        return;
      }
      const body = await readBody(req);
      const name = String(body.instanceName || body.name || "").trim();
      if (!name) {
        send(res, 400, { error: "instanceName is required" });
        return;
      }
      seedInstance(name);
      send(res, 201, { instance: { instanceName: name, state: "open" } });
      return;
    }

    if (req.method === "POST" && path === "/webhook/messages") {
      const body = await readBody(req);
      const name = String(body.instance || body.instanceName || "bench-1");
      const data = seedInstance(name);
      const chatId = String(body.chat_id || "5511999999999@s.whatsapp.net");
      const id = String(body.id || `in-${inboundTotal + 1}`);
      const record = {
        id,
        key: { remoteJid: chatId, fromMe: false, id },
        message: { conversation: String(body.text || "burst") },
        fromMe: false,
        timestamp: Math.floor(Date.now() / 1000),
      };
      const list = data.messages.get(chatId) || [];
      list.push(record);
      data.messages.set(chatId, list);
      data.inbound += 1;
      inboundTotal += 1;
      send(res, 202, { accepted: true, id });
      return;
    }

    if (!authorized(req) && path !== "/health") {
      send(res, 401, { error: "unauthorized" });
      return;
    }

    const statusName = instanceFrom(path, "/instance/connectionState/");
    if (req.method === "GET" && statusName) {
      const data = instances.get(statusName) || seedInstance(statusName);
      send(res, 200, {
        instance: { instanceName: statusName, state: data.state },
      });
      return;
    }

    const chatsName = instanceFrom(path, "/chat/findChats/");
    if (req.method === "POST" && chatsName) {
      const data = instances.get(chatsName) || seedInstance(chatsName);
      send(res, 200, data.chats);
      return;
    }

    const messagesName = instanceFrom(path, "/chat/findMessages/");
    if (req.method === "POST" && messagesName) {
      const body = await readBody(req);
      const data = instances.get(messagesName) || seedInstance(messagesName);
      const chatId =
        (body.where && body.where.key && body.where.key.remoteJid) ||
        "5511999999999@s.whatsapp.net";
      send(res, 200, {
        messages: {
          total: (data.messages.get(chatId) || []).length,
          records: data.messages.get(chatId) || [],
        },
      });
      return;
    }

    const sendName = instanceFrom(path, "/message/sendText/");
    if (req.method === "POST" && sendName) {
      const body = await readBody(req);
      const data = instances.get(sendName) || seedInstance(sendName);
      const number = String(body.number || "");
      const text = String(body.text || "");
      if (!number || !text) {
        send(res, 400, { error: "number and text are required" });
        return;
      }
      sendSeq += 1;
      const chatId = number.includes("@") ? number : `${number}@s.whatsapp.net`;
      const id = `node-sent-${sendSeq}`;
      const record = {
        id,
        key: { remoteJid: chatId, fromMe: true, id },
        message: { conversation: text },
        fromMe: true,
        timestamp: Math.floor(Date.now() / 1000),
      };
      const list = data.messages.get(chatId) || [];
      list.push(record);
      data.messages.set(chatId, list);
      if (!data.chats.some((chat) => chat.remoteJid === chatId)) {
        data.chats.push({ remoteJid: chatId, pushName: null, unreadCount: 0 });
      }
      send(res, 201, {
        key: { remoteJid: chatId, fromMe: true, id },
        message: { conversation: text },
        status: "PENDING",
      });
      return;
    }

    send(res, 404, { error: "not_found", path });
  } catch (err) {
    send(res, 500, { error: "internal", message: String(err && err.message ? err.message : err) });
  }
});

server.listen(port, host, () => {
  process.stdout.write(`node-baseline listening on ${host}:${port}\n`);
});
