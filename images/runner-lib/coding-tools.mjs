import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { promisify } from "node:util";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import {
  BROKER_SHIM, SANDBOX_GATE_SHIM, brokerShimEnv, gateShimEnv,
} from "./contract.mjs";

const error = (text) => ({ text, isError: true });
const MAX_BYTES = 256 * 1024;

// Use the same canonical path for policy and execution. Reject aliases, links,
// devices and pipes, including symlinks in any existing parent directory.
function workspaceFile(root, name) {
  const target = path.resolve(root, name);
  if (!target.startsWith(root + path.sep)) throw new Error("Outside workspace");
  let current = root;
  for (const part of path.relative(root, target).split(path.sep)) {
    current = path.join(current, part);
    const stat = fs.lstatSync(current, { throwIfNoEntry: false });
    if (stat && (current === target ? !stat.isFile() || stat.nlink !== 1 : !stat.isDirectory())) {
      throw new Error("Unsafe path");
    }
  }
  return target;
}

export function workspaceTools(env, client, harness) {
  const root = fs.realpathSync(env.WORKSPACE);
  function tool(name, description, fields, execute) {
    return {
      name, description,
      inputSchema: {
        type: "object", additionalProperties: false, required: fields,
        properties: Object.fromEntries(fields.map(k => [k, { type: "string" }])),
      },
      async execute(args, { signal }) {
        if (!fields.every(k => typeof args?.[k] === "string")) return error("Invalid arguments");
        const input = Object.fromEntries(fields.map(k => [k, args[k]]));
        try {
          if (fields.includes("file_path")) input.file_path = workspaceFile(root, input.file_path);
          const verdict = await client.requestPermission(name, input, harness + "_" + randomUUID());
          if (verdict.decision !== "allow" || signal?.aborted) return error("Denied by FluidBox");
          if (input.file_path) workspaceFile(root, input.file_path);
          return await execute(input, signal);
        } catch {
          return error("Tool failed. Check the workspace path, size and permissions.");
        }
      },
    };
  }
  return [
    tool("Read", "Read a UTF-8 workspace file (up to 256 KiB).", ["file_path"], ({ file_path }) => {
      const fd = fs.openSync(file_path, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW);
      try {
        if (fs.fstatSync(fd).size > MAX_BYTES) return error("File too large");
        return fs.readFileSync(fd, "utf8");
      } finally {
        fs.closeSync(fd);
      }
    }),
    tool("Write", "Create or replace a UTF-8 workspace file.", ["file_path", "content"], ({ file_path, content }) => {
      fs.mkdirSync(path.dirname(file_path), { recursive: true });
      const { O_WRONLY, O_CREAT, O_TRUNC, O_NOFOLLOW } = fs.constants;
      fs.writeFileSync(file_path, content, { flag: O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW });
      return "Saved " + file_path;
    }),
    tool("Bash", "Run one shell command in the workspace.", ["command"], async ({ command }, signal) => {
      try {
        const { stdout, stderr } = await promisify(execFile)("/bin/bash", ["-c", command], {
          cwd: root, signal, timeout: 120_000, maxBuffer: MAX_BYTES,
          env: { PATH: process.env.PATH, HOME: process.env.HOME, LANG: "C.UTF-8" },
        });
        return stdout + stderr || "Command succeeded";
      } catch (e) {
        return error(("Command failed: " + e.code + "\n" + (e.stdout || "") + (e.stderr || "")).slice(0, MAX_BYTES));
      }
    }),
  ];
}

// Only frozen schemas are offered. Both shims gate each invocation independently
// and the broker shim preserves call identity across transport retries.
export async function connectTools(env, clients) {
  const tools = [];
  for (const srv of env.CAPABILITIES.servers) {
    const brokered = srv.class === "brokered";
    if (!brokered && srv.class !== "sandbox") throw new Error("Unknown server class");
    const client = new Client({ name: "fluidbox-runner", version: "1" });
    clients.push(client);
    await client.connect(new StdioClientTransport({
      command: process.execPath, args: [brokered ? BROKER_SHIM : SANDBOX_GATE_SHIM],
      env: brokered ? brokerShimEnv(env, srv) : gateShimEnv(env, srv),
    }));
    for (const t of srv.tools) {
      tools.push({
        name: "mcp__" + srv.name + "__" + t.name,
        description: t.description || t.name,
        inputSchema: t.input_schema || { type: "object" },
        async execute(args, { signal }) {
          const result = await client.callTool({ name: t.name, arguments: args }, undefined, {
            signal, timeout: 13 * 60_000,
          });
          return result.isError ? error(JSON.stringify(result.content)) : result.content;
        },
      });
    }
  }
  return tools;
}
