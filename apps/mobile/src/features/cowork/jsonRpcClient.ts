import { z } from "zod";

import type {
  CoworkItemDeltaNotification,
  CoworkItemNotification,
  CoworkReasoningDeltaNotification,
  CoworkThreadListResult,
  CoworkThreadReadResult,
  CoworkThreadResumeResult,
  CoworkThreadStartResult,
  CoworkTurnCompletedNotification,
  CoworkTurnStartedNotification,
} from "./protocolTypes";
import {
  coworkItemDeltaNotificationSchema,
  coworkItemNotificationSchema,
  coworkReasoningDeltaNotificationSchema,
  coworkThreadListResultSchema,
  coworkThreadReadResultSchema,
  coworkThreadResumeResultSchema,
  coworkThreadStartResultSchema,
  coworkTurnCompletedNotificationSchema,
  coworkTurnStartedNotificationSchema,
} from "./protocolTypes";

const jsonRpcIdSchema = z.union([z.string(), z.number().finite()]);
const JSONRPC_INVALID_PARAMS_ERROR_CODE = -32602;
const JSONRPC_NOT_INITIALIZED_ERROR_CODE = -32002;
const JSONRPC_ALREADY_INITIALIZED_ERROR_CODE = -32003;

const jsonRpcRequestSchema = z
  .object({
    id: jsonRpcIdSchema,
    method: z.string().trim().min(1),
    params: z.unknown().optional(),
  })
  .strict();

const jsonRpcNotificationSchema = z
  .object({
    method: z.string().trim().min(1),
    params: z.unknown().optional(),
  })
  .strict();

const jsonRpcResponseSchema = z
  .object({
    id: jsonRpcIdSchema,
    result: z.unknown().optional(),
    error: z
      .object({
        code: z.number(),
        message: z.string(),
        data: z.unknown().optional(),
      })
      .optional(),
  })
  .strict()
  .refine((value) => value.result !== undefined || value.error !== undefined, {
    message: "Response must include result or error.",
  });

export type JsonRpcId = z.infer<typeof jsonRpcIdSchema>;

type JsonRpcRequestMessage = z.infer<typeof jsonRpcRequestSchema>;
type JsonRpcNotificationMessage = z.infer<typeof jsonRpcNotificationSchema>;
type JsonRpcResponseMessage = z.infer<typeof jsonRpcResponseSchema>;
type JsonRpcResponseErrorPayload = NonNullable<JsonRpcResponseMessage["error"]>;

class JsonRpcResponseError extends Error {
  readonly code: number;
  readonly data?: unknown;

  constructor(error: JsonRpcResponseErrorPayload) {
    super(error.message);
    Object.setPrototypeOf(this, JsonRpcResponseError.prototype);
    this.name = "JsonRpcResponseError";
    this.code = error.code;
    this.data = error.data;
  }
}

function readErrorCode(error: unknown): number | undefined {
  if (error && typeof error === "object" && "code" in error) {
    const code = (error as { code: unknown }).code;
    return typeof code === "number" ? code : undefined;
  }
  return undefined;
}

function readErrorMessage(error: unknown): string | undefined {
  if (error && typeof error === "object" && "message" in error) {
    const message = (error as { message: unknown }).message;
    return typeof message === "string" ? message : undefined;
  }
  return undefined;
}

function matchesJsonRpcError(error: unknown, code: number, message: string): boolean {
  return readErrorCode(error) === code || readErrorMessage(error) === message;
}

export type CoworkTurnInputPart =
  | { type: "text"; text: string }
  | { type: "file"; filename: string; contentBase64: string; mimeType: string }
  | { type: "uploadedFile"; filename: string; path: string; mimeType: string };

export type CoworkUploadedFile = {
  type: "file_uploaded";
  filename: string;
  path: string;
  sessionId?: string;
};

const coworkUploadedFileResultSchema = z
  .object({
    event: z
      .object({
        type: z.literal("file_uploaded"),
        filename: z.string().trim().min(1),
        path: z.string().trim().min(1),
        sessionId: z.string().trim().min(1).optional(),
      })
      .passthrough(),
  })
  .strict();

export type JsonRpcServerRequest =
  | {
      method: "item/tool/requestUserInput";
      id: JsonRpcId;
      params: {
        threadId: string;
        turnId?: string | null;
        requestId: string;
        itemId: string;
        question: string;
        options?: string[];
      };
    }
  | {
      method: "item/commandExecution/requestApproval";
      id: JsonRpcId;
      params: {
        threadId: string;
        turnId?: string | null;
        requestId: string;
        itemId: string;
        command: string;
        dangerous: boolean;
        reason: string;
        detail?: string;
        category?: "filesystem" | "network";
      };
    };

export type JsonRpcNotification =
  | { method: "thread/started"; params: { thread: CoworkThreadListResult["threads"][number] } }
  | { method: "workspace/listChanged"; params: { revision: number } }
  | { method: "turn/started"; params: CoworkTurnStartedNotification }
  | { method: "item/started"; params: CoworkItemNotification }
  | { method: "item/completed"; params: CoworkItemNotification }
  | { method: "item/agentMessage/delta"; params: CoworkItemDeltaNotification }
  | { method: "item/reasoning/delta"; params: CoworkReasoningDeltaNotification }
  | { method: "turn/completed"; params: CoworkTurnCompletedNotification }
  | {
      method: "serverRequest/resolved";
      params: {
        threadId: string;
        requestId: string;
        response?: { kind: "ask"; answer: string } | { kind: "approval"; approved: boolean };
      };
    };

type PendingRequest = {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  timeoutHandle: ReturnType<typeof setTimeout>;
};

type JsonRpcClientOptions = {
  clientInfo: {
    name: string;
    version: string;
  };
  send: (text: string) => Promise<void> | void;
  onNotification?: (notification: JsonRpcNotification) => void;
  onServerRequest?: (request: JsonRpcServerRequest) => void;
  requestTimeoutMs?: number;
};

function parseJsonMessage(
  raw: string,
): JsonRpcRequestMessage | JsonRpcNotificationMessage | JsonRpcResponseMessage {
  const parsed = JSON.parse(raw) as unknown;
  const requestResult = jsonRpcRequestSchema.safeParse(parsed);
  if (requestResult.success) {
    return requestResult.data;
  }
  const responseResult = jsonRpcResponseSchema.safeParse(parsed);
  if (responseResult.success) {
    return responseResult.data;
  }
  return jsonRpcNotificationSchema.parse(parsed);
}

function normalizeNotification(message: JsonRpcNotificationMessage): JsonRpcNotification | null {
  switch (message.method) {
    case "thread/started":
      return {
        method: "thread/started",
        params: z
          .object({
            thread: coworkThreadListResultSchema.shape.threads.element,
          })
          .strict()
          .parse(message.params),
      };
    case "workspace/listChanged":
      return {
        method: "workspace/listChanged",
        params: z
          .object({
            revision: z.number().int().nonnegative(),
          })
          .strict()
          .parse(message.params),
      };
    case "turn/started":
      return {
        method: "turn/started",
        params: coworkTurnStartedNotificationSchema.parse(message.params),
      };
    case "item/started":
      return {
        method: "item/started",
        params: coworkItemNotificationSchema.parse(message.params),
      };
    case "item/completed":
      return {
        method: "item/completed",
        params: coworkItemNotificationSchema.parse(message.params),
      };
    case "item/agentMessage/delta":
      return {
        method: "item/agentMessage/delta",
        params: coworkItemDeltaNotificationSchema.parse(message.params),
      };
    case "item/reasoning/delta":
      return {
        method: "item/reasoning/delta",
        params: coworkReasoningDeltaNotificationSchema.parse(message.params),
      };
    case "turn/completed":
      return {
        method: "turn/completed",
        params: coworkTurnCompletedNotificationSchema.parse(message.params),
      };
    case "serverRequest/resolved":
      return {
        method: "serverRequest/resolved",
        params: z
          .object({
            threadId: z.string().trim().min(1),
            requestId: z.string().trim().min(1),
            response: z
              .discriminatedUnion("kind", [
                z.object({ kind: z.literal("ask"), answer: z.string() }).strict(),
                z.object({ kind: z.literal("approval"), approved: z.boolean() }).strict(),
              ])
              .optional(),
          })
          .strict()
          .parse(message.params),
      };
    default:
      return null;
  }
}

function normalizeServerRequest(message: JsonRpcRequestMessage): JsonRpcServerRequest | null {
  switch (message.method) {
    case "item/tool/requestUserInput":
      return {
        method: message.method,
        id: message.id,
        params: z
          .object({
            threadId: z.string().trim().min(1),
            turnId: z.string().trim().min(1).nullable().optional(),
            requestId: z.string().trim().min(1),
            itemId: z.string().trim().min(1),
            question: z.string(),
            options: z.array(z.string()).optional(),
          })
          .strict()
          .parse(message.params),
      };
    case "item/commandExecution/requestApproval":
      return {
        method: message.method,
        id: message.id,
        params: z
          .object({
            threadId: z.string().trim().min(1),
            turnId: z.string().trim().min(1).nullable().optional(),
            requestId: z.string().trim().min(1),
            itemId: z.string().trim().min(1),
            command: z.string(),
            dangerous: z.boolean(),
            reason: z.string(),
            detail: z.string().optional(),
            category: z.enum(["filesystem", "network"]).optional(),
          })
          .strict()
          .parse(message.params),
      };
    default:
      return null;
  }
}

export class CoworkJsonRpcClient {
  private readonly requestTimeoutMs: number;
  private readonly sendTransport: (text: string) => Promise<void> | void;
  private readonly onNotification?: (notification: JsonRpcNotification) => void;
  private readonly onServerRequest?: (request: JsonRpcServerRequest) => void;
  private nextId = 0;
  private initialized: boolean = false;
  private readonly pending = new Map<JsonRpcId, PendingRequest>();
  private readonly clientInfo: JsonRpcClientOptions["clientInfo"];
  private initializePromise: Promise<void> | null = null;
  private transportGeneration = 0;
  private serverSupportsToolRetryLineage = false;

  constructor(options: JsonRpcClientOptions) {
    this.requestTimeoutMs = Math.max(1, options.requestTimeoutMs ?? 15_000);
    this.sendTransport = options.send;
    this.onNotification = options.onNotification;
    this.onServerRequest = options.onServerRequest;
    this.clientInfo = options.clientInfo;
  }

  resetTransportSession(reason = "Transport disconnected."): void {
    this.transportGeneration += 1;
    this.initialized = false;
    this.initializePromise = null;
    this.serverSupportsToolRetryLineage = false;
    this.rejectAllPending(reason);
  }

  get supportsToolRetryLineage(): boolean {
    return this.serverSupportsToolRetryLineage;
  }

  get transportSessionGeneration(): number {
    return this.transportGeneration;
  }

  async initialize(): Promise<void> {
    if (this.initialized) {
      return;
    }
    if (this.initializePromise) {
      return await this.initializePromise;
    }
    const generation = this.transportGeneration;
    const initializePromise = (async () => {
      try {
        let initializeResult: unknown;
        try {
          initializeResult = await this.request("initialize", {
            clientInfo: this.clientInfo,
            capabilities: {
              experimentalApi: true,
              toolRetryLineage: true,
            },
          });
        } catch (error) {
          if (readErrorCode(error) !== JSONRPC_INVALID_PARAMS_ERROR_CODE) {
            throw error;
          }
          if (generation !== this.transportGeneration) {
            throw new Error("Transport session reset while initializing.");
          }
          this.serverSupportsToolRetryLineage = false;
          initializeResult = await this.request("initialize", {
            clientInfo: this.clientInfo,
            capabilities: {
              experimentalApi: true,
            },
          });
        }
        if (generation !== this.transportGeneration) {
          throw new Error("Transport session reset while initializing.");
        }
        if (initializeResult && typeof initializeResult === "object") {
          const result = initializeResult as Record<string, unknown>;
          const capabilities =
            result.capabilities && typeof result.capabilities === "object"
              ? (result.capabilities as Record<string, unknown>)
              : null;
          this.serverSupportsToolRetryLineage = capabilities?.toolRetryLineage === true;
        }
      } catch (error) {
        if (
          !matchesJsonRpcError(error, JSONRPC_ALREADY_INITIALIZED_ERROR_CODE, "Already initialized")
        ) {
          throw error;
        }
      }
      if (generation !== this.transportGeneration) {
        throw new Error("Transport session reset while initializing.");
      }
      await this.notify("initialized", {});
      if (generation !== this.transportGeneration) {
        throw new Error("Transport session reset while initializing.");
      }
      this.initialized = true;
    })().finally(() => {
      if (this.initializePromise === initializePromise) {
        this.initializePromise = null;
      }
    });
    this.initializePromise = initializePromise;
    return await initializePromise;
  }

  async requestThreadList(
    cwd?: string,
    limit?: number,
    offset?: number,
  ): Promise<CoworkThreadListResult> {
    const initializing = this.ensureInitialized();
    if (initializing) await initializing;
    const params: Record<string, unknown> = {};
    if (cwd) {
      params.cwd = cwd;
    }
    if (limit !== undefined) {
      params.limit = limit;
    }
    if (offset !== undefined) {
      params.offset = offset;
    }
    const result = await this.request("thread/list", params);
    return coworkThreadListResultSchema.parse(result);
  }

  async startThread(options: {
    cwd?: string;
    clientThreadId: string;
    provider?: string;
    model?: string;
  }): Promise<CoworkThreadStartResult> {
    const initializing = this.ensureInitialized();
    if (initializing) await initializing;
    const result = await this.request("thread/start", options);
    return coworkThreadStartResultSchema.parse(result);
  }

  async readThread(
    threadId: string,
    options?: { includeTurns?: boolean },
  ): Promise<CoworkThreadReadResult> {
    const initializing = this.ensureInitialized();
    if (initializing) await initializing;
    const result = await this.request("thread/read", {
      threadId,
      ...(options?.includeTurns ? { includeTurns: true } : {}),
    });
    return coworkThreadReadResultSchema.parse(result);
  }

  async resumeThread(
    threadId: string,
    options?: { afterSeq?: number },
  ): Promise<CoworkThreadResumeResult> {
    const initializing = this.ensureInitialized();
    if (initializing) await initializing;
    const result = await this.request("thread/resume", {
      threadId,
      ...(options?.afterSeq !== undefined ? { afterSeq: options.afterSeq } : {}),
    });
    return coworkThreadResumeResultSchema.parse(result);
  }

  async startTurn(
    threadId: string,
    input: string | CoworkTurnInputPart[],
    clientMessageId?: string,
    retryToolItemIds?: string[],
  ): Promise<void> {
    if (retryToolItemIds && retryToolItemIds.length > 0 && !this.serverSupportsToolRetryLineage) {
      throw new Error("This server does not support exact tool retries.");
    }
    await this.request("turn/start", {
      threadId,
      input: typeof input === "string" ? [{ type: "text", text: input }] : input,
      ...(clientMessageId ? { clientMessageId } : {}),
      ...(retryToolItemIds && retryToolItemIds.length > 0
        ? { retry: { toolItemIds: retryToolItemIds } }
        : {}),
    });
  }

  async uploadFile(params: {
    cwd?: string;
    filename: string;
    contentBase64: string;
  }): Promise<CoworkUploadedFile> {
    const result = await this.request("cowork/session/file/upload", params);
    return coworkUploadedFileResultSchema.parse(result).event;
  }

  async interruptTurn(threadId: string): Promise<void> {
    await this.request("turn/interrupt", { threadId });
  }

  async call<T = unknown>(method: string, params?: Record<string, unknown>): Promise<T> {
    const result = await this.request(method, params);
    return result as T;
  }

  async respondServerRequest(id: JsonRpcId, result: unknown): Promise<void> {
    await this.sendWithoutResponse(JSON.stringify({ id, result }), "server response");
  }

  async rejectServerRequest(id: JsonRpcId, message: string): Promise<void> {
    await this.sendWithoutResponse(
      JSON.stringify({
        id,
        error: {
          code: -32000,
          message,
        },
      }),
      "server response",
    );
  }

  async handleIncoming(raw: string): Promise<void> {
    let message: JsonRpcRequestMessage | JsonRpcNotificationMessage | JsonRpcResponseMessage;
    try {
      message = parseJsonMessage(raw);
    } catch (err) {
      console.warn("[jsonRpcClient] Failed to parse message:", err);
      return;
    }
    if ("id" in message && "method" in message) {
      try {
        const serverRequest = normalizeServerRequest(message);
        if (serverRequest && this.onServerRequest) {
          this.onServerRequest(serverRequest);
        }
      } catch (err) {
        console.warn("[jsonRpcClient] Failed to normalize server request:", err);
        return;
      }
      return;
    }
    if ("id" in message && !("method" in message)) {
      const pending = this.pending.get(message.id);
      if (!pending) {
        return;
      }
      this.pending.delete(message.id);
      clearTimeout(pending.timeoutHandle);
      if (message.error) {
        pending.reject(new JsonRpcResponseError(message.error));
        return;
      }
      pending.resolve(message.result);
      return;
    }
    if ("method" in message) {
      try {
        const notification = normalizeNotification(message as JsonRpcNotificationMessage);
        if (notification) {
          this.onNotification?.(notification);
        }
      } catch (err) {
        console.warn("[jsonRpcClient] Failed to normalize notification:", err);
        return;
      }
    }
  }

  private async notify(method: string, params?: unknown): Promise<void> {
    await this.sendWithoutResponse(
      JSON.stringify({
        method,
        ...(params !== undefined ? { params } : {}),
      }),
      method,
    );
  }

  private async sendWithoutResponse(text: string, operation: string): Promise<void> {
    let timeoutHandle: ReturnType<typeof setTimeout> | null = null;
    const timeout = new Promise<void>((_resolve, reject) => {
      timeoutHandle = setTimeout(() => {
        reject(new Error(`JSON-RPC send timed out: ${operation}`));
      }, this.requestTimeoutMs);
    });

    try {
      await Promise.race([Promise.resolve(this.sendTransport(text)), timeout]);
    } finally {
      if (timeoutHandle !== null) {
        clearTimeout(timeoutHandle);
      }
    }
  }

  private ensureInitialized(): Promise<void> | null {
    if (!this.initialized) {
      return this.initialize();
    }
    return null;
  }

  private async request(
    method: string,
    params?: unknown,
    retryNotInitialized = true,
  ): Promise<unknown> {
    const generation = this.transportGeneration;
    const id = ++this.nextId;
    const promise = new Promise<unknown>((resolve, reject) => {
      const timeoutHandle = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`JSON-RPC request timed out: ${method}`));
      }, this.requestTimeoutMs);
      this.pending.set(id, { resolve, reject, timeoutHandle });
    });
    // `sendTransport` can be slow or stall while the timeout rejects this promise.
    // Attach a handler immediately so React Native does not surface the expected
    // bootstrap retry as an uncaught promise before this method reaches `await promise`.
    void promise.catch(() => undefined);
    try {
      let sendPromise: Promise<void>;
      try {
        sendPromise = Promise.resolve(
          this.sendTransport(
            JSON.stringify({
              id,
              method,
              ...(params !== undefined ? { params } : {}),
            }),
          ),
        );
      } catch (error) {
        this.rejectPending(id, error);
        sendPromise = Promise.resolve();
      }
      const settledSend = sendPromise.catch((error: unknown) => {
        this.rejectPending(id, error);
      });
      await Promise.race([settledSend, promise]);
      return await promise;
    } catch (error) {
      if (
        method !== "initialize" &&
        retryNotInitialized &&
        generation === this.transportGeneration &&
        matchesJsonRpcError(error, JSONRPC_NOT_INITIALIZED_ERROR_CODE, "Not initialized")
      ) {
        this.initialized = false;
        this.initializePromise = null;
        await this.initialize();
        if (generation !== this.transportGeneration) {
          throw error;
        }
        return await this.request(method, params, false);
      }
      throw error;
    }
  }

  private rejectPending(id: JsonRpcId, error: unknown): void {
    const pending = this.pending.get(id);
    if (!pending) {
      return;
    }
    this.pending.delete(id);
    clearTimeout(pending.timeoutHandle);
    pending.reject(error instanceof Error ? error : new Error(String(error)));
  }

  private rejectAllPending(reason: string): void {
    for (const [id, pending] of this.pending.entries()) {
      this.pending.delete(id);
      clearTimeout(pending.timeoutHandle);
      pending.reject(new Error(reason));
    }
  }
}
