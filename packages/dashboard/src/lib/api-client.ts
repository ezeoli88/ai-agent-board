import type {
  Task,
  CreateTaskInput,
  UpdateTaskInput,
  TaskChangesResponse,
  RequestChangesResponse,
  PRMergedResponse,
  PRClosedResponse,
  PRCommentsResponse,
} from "@/features/tasks/types";
import type {
  Spec,
  SpecAttachment,
  CreateSpecInput,
  UpdateSpecInput,
} from "@/features/specs/types";
import type { ActionResponse, CleanupWorktreeResponse } from "@/types/api";
import { getAuthToken } from "./auth";

// API error response from backend (matches shared ApiError schema)
interface ApiErrorResponse {
  error: string;
  message?: string;
  details?: { field: string; message: string }[];
  code?: string;
}

// Base URL: use env var in dev, otherwise same origin (production/binary mode)
const API_BASE_URL =
  import.meta.env.VITE_API_BASE_URL || window.location.origin;

// Custom error class for API errors
export class ApiClientError extends Error {
  public readonly statusCode: number;
  public readonly code?: string;
  public readonly details?: Record<string, string[]>;

  constructor(
    message: string,
    statusCode: number,
    code?: string,
    details?: Record<string, string[]>,
  ) {
    super(message);
    this.name = "ApiClientError";
    this.statusCode = statusCode;
    this.code = code;
    this.details = details;
  }
}

// Request options type
interface RequestOptions extends Omit<RequestInit, "body"> {
  body?: unknown;
  params?: Record<string, string | number | boolean | undefined>;
}

// Build URL with query parameters
function buildUrl(
  endpoint: string,
  params?: Record<string, string | number | boolean | undefined>,
): string {
  const url = new URL(`/api${endpoint}`, API_BASE_URL);

  if (params) {
    Object.entries(params).forEach(([key, value]) => {
      if (value !== undefined) {
        url.searchParams.append(key, String(value));
      }
    });
  }

  return url.toString();
}

/**
 * Gets AI configuration from localStorage
 */
function getAIConfigHeaders(): Record<string, string> {
  if (typeof window === "undefined") return {};

  try {
    const setupConfig = localStorage.getItem("dash-agent-setup-config");
    if (setupConfig) {
      const config = JSON.parse(setupConfig);
      if (config.aiProvider && config.aiApiKey) {
        return {
          "X-AI-Provider": config.aiProvider,
          "X-AI-API-Key": config.aiApiKey,
        };
      }
    }
  } catch (e) {
    console.error("Failed to get AI config from localStorage:", e);
  }

  return {};
}

// Generic fetch wrapper
async function request<T>(
  endpoint: string,
  options: RequestOptions = {},
): Promise<T> {
  const { body, params, headers: customHeaders, ...restOptions } = options;

  const url = buildUrl(endpoint, params);

  const authToken = getAuthToken();
  // FormData: the browser sets the multipart Content-Type with its boundary
  const isFormData = typeof FormData !== "undefined" && body instanceof FormData;
  const headers: HeadersInit = {
    ...(isFormData ? {} : { "Content-Type": "application/json" }),
    ...(authToken ? { Authorization: `Bearer ${authToken}` } : {}),
    ...customHeaders,
  };

  const config: RequestInit = {
    ...restOptions,
    headers,
    cache: "no-store",
    body: isFormData ? body : body ? JSON.stringify(body) : undefined,
  };

  try {
    const response = await fetch(url, config);

    // Detect server restarts via startup ID header
    const serverId = response.headers.get("X-Server-ID");
    if (serverId) {
      const storedId = localStorage.getItem("agent-board-server-id");
      if (storedId && storedId !== serverId) {
        // Server restarted — store new ID and notify the app
        localStorage.setItem("agent-board-server-id", serverId);
        window.dispatchEvent(new Event("server-restart"));
      } else if (!storedId) {
        // First request — just store the ID
        localStorage.setItem("agent-board-server-id", serverId);
      }
    }

    // Handle non-OK responses
    if (!response.ok) {
      let errorData: ApiErrorResponse | null = null;

      try {
        errorData = await response.json();
      } catch {
        // Response is not JSON
      }

      // Convert array-based details to Record format
      let details: Record<string, string[]> | undefined;
      if (errorData?.details) {
        details = {};
        for (const detail of errorData.details) {
          if (!details[detail.field]) {
            details[detail.field] = [];
          }
          details[detail.field].push(detail.message);
        }
      }

      throw new ApiClientError(
        errorData?.message ||
          errorData?.error ||
          `HTTP Error: ${response.status} ${response.statusText}`,
        response.status,
        errorData?.code,
        details,
      );
    }

    // Handle 204 No Content
    if (response.status === 204) {
      return undefined as T;
    }

    return response.json();
  } catch (error) {
    if (error instanceof ApiClientError) {
      throw error;
    }

    // Network or other errors
    throw new ApiClientError(
      error instanceof Error ? error.message : "An unknown error occurred",
      0,
    );
  }
}

// API client with typed methods
export const apiClient = {
  // Generic methods
  get: <T>(endpoint: string, options?: RequestOptions) =>
    request<T>(endpoint, { ...options, method: "GET" }),

  post: <T>(endpoint: string, body?: unknown, options?: RequestOptions) =>
    request<T>(endpoint, { ...options, method: "POST", body }),

  put: <T>(endpoint: string, body?: unknown, options?: RequestOptions) =>
    request<T>(endpoint, { ...options, method: "PUT", body }),

  patch: <T>(endpoint: string, body?: unknown, options?: RequestOptions) =>
    request<T>(endpoint, { ...options, method: "PATCH", body }),

  delete: <T>(endpoint: string, options?: RequestOptions) =>
    request<T>(endpoint, { ...options, method: "DELETE" }),

  // Task-specific endpoints
  tasks: {
    getAll: (params?: {
      status?: string;
      search?: string;
      repository_id?: string;
    }) => apiClient.get<Task[]>("/tasks", { params }),

    getById: (id: string) => apiClient.get<Task>(`/tasks/${id}`),

    create: (data: CreateTaskInput) => apiClient.post<Task>("/tasks", data),

    update: (id: string, data: UpdateTaskInput) =>
      apiClient.patch<Task>(`/tasks/${id}`, data),

    delete: (id: string) => apiClient.delete<void>(`/tasks/${id}`),

    // Task actions
    start: (id: string) => apiClient.post<Task>(`/tasks/${id}/start`),

    cancel: (id: string) => apiClient.post<Task>(`/tasks/${id}/cancel`),

    retry: (id: string) => apiClient.post<Task>(`/tasks/${id}/retry`),

    // Get task logs
    getLogs: (id: string) => apiClient.get<string[]>(`/tasks/${id}/logs`),
  },
};

/**
 * GET /tasks/:id/merge-local. Offered for a standard task in review whose repository was added
 * from this computer and has no GitHub or GitLab remote, where Create PR can't work.
 */
export type MergeLocalInfo =
  | {
      available: true;
      task_branch: string;
      target_branch: string;
      repo_path: string;
      has_hosted_remote?: boolean;
    }
  | { available: false; reason: string };

export interface RunAdversarialReviewRequest {
  agent_type?: string;
  agent_model?: string;
  agent_effort?: string;
}

export interface RunAdversarialReviewResponse {
  status: string;
  message: string;
  adversarial_review?: Task["adversarial_review"];
}

/** POST /tasks/:id/merge-local. A refusal is a 409 whose message says why and what to do. */
export interface MergeLocallyResponse {
  status: "done";
  merge: "fast_forward" | "merge_commit" | "already_merged";
  /** The target branch's tip after the merge */
  commit: string;
  task_branch: string;
  target_branch: string;
  repo_path: string;
  /** The working tree whose files the merge updated, if the target branch is checked out */
  checkout: string | null;
  message: string;
  warnings: string[];
}

// Standalone tasksApi for use with TanStack Query hooks
export const tasksApi = {
  getAll: async (filters?: {
    status?: string[];
    search?: string;
    repository_id?: string;
    spec_id?: string;
  }) => {
    const params: Record<string, string | undefined> = {};

    if (filters?.status && filters.status.length > 0) {
      params.status = filters.status.join(",");
    }
    if (filters?.search) {
      params.search = filters.search;
    }
    if (filters?.repository_id) {
      params.repository_id = filters.repository_id;
    }
    if (filters?.spec_id) {
      params.spec_id = filters.spec_id;
    }

    return apiClient.get<Task[]>("/tasks", { params });
  },

  getById: (id: string) => apiClient.get<Task>(`/tasks/${id}`),

  create: (data: CreateTaskInput) => apiClient.post<Task>("/tasks", data),

  update: (id: string, data: UpdateTaskInput) =>
    apiClient.patch<Task>(`/tasks/${id}`, data),

  delete: (id: string) => apiClient.delete<void>(`/tasks/${id}`),

  getLogs: (id: string) => apiClient.get<string[]>(`/tasks/${id}/logs`),

  // ==========================================================================
  // Task Actions
  // ==========================================================================

  /** Start a draft task (status: draft -> running) */
  start: (id: string) =>
    apiClient.post<ActionResponse>(`/tasks/${id}/start`),

  /** Approve plan and start implementation (status: plan_review -> coding) */
  approvePlan: (id: string) =>
    apiClient.post<ActionResponse>(`/tasks/${id}/approve-plan`),

  /** Execute task (start Dev Agent or legacy agent) */
  execute: (id: string) =>
    apiClient.post<ActionResponse>(`/tasks/${id}/execute`),

  /** Approve and create PR (status: awaiting_review/review -> pr_created) */
  approve: (id: string) =>
    apiClient.post<ActionResponse>(`/tasks/${id}/approve`),

  /** Whether Merge locally is offered for a standard task in review, and what into what */
  mergeLocalInfo: (id: string) =>
    apiClient.get<MergeLocalInfo>(`/tasks/${id}/merge-local`),

  /** Merge the task's branch into its target branch in the local repository (status: awaiting_review -> done) */
  mergeLocally: (id: string) =>
    apiClient.post<MergeLocallyResponse>(`/tasks/${id}/merge-local`),

  /** Run the spec PR's checks again on its last commit (status: awaiting_review -> coding) */
  verify: (id: string) => apiClient.post<ActionResponse>(`/tasks/${id}/verify`),

  /** Run a read-only adversarial code review on a spec PR card */
  runAdversarialReview: (id: string, body?: RunAdversarialReviewRequest) =>
    apiClient.post<RunAdversarialReviewResponse>(`/tasks/${id}/adversarial-review`, body ?? {}),

  /** Mark one finding from an adversarial review as resolved or unresolved */
  patchAdversarialFinding: (id: string, finding_id: string, resolved: boolean) =>
    apiClient.patch<Task>(`/tasks/${id}/adversarial-review`, { finding_id, resolved }),

  /** Cancel running agent */
  cancel: (id: string) => apiClient.post<ActionResponse>(`/tasks/${id}/cancel`),

  /** Extend agent timeout */
  extend: (id: string) => apiClient.post<ActionResponse>(`/tasks/${id}/extend`),

  /** Send feedback to running agent */
  feedback: (id: string, message: string) =>
    apiClient.post<ActionResponse>(`/tasks/${id}/feedback`, { message }),

  // PR-related action endpoints
  requestChanges: (id: string, feedback: string) =>
    apiClient.post<RequestChangesResponse>(`/tasks/${id}/request-changes`, {
      feedback,
    }),

  markPRMerged: (id: string) =>
    apiClient.post<PRMergedResponse>(`/tasks/${id}/pr-merged`),

  markPRClosed: (id: string) =>
    apiClient.post<PRClosedResponse>(`/tasks/${id}/pr-closed`),

  getChanges: (id: string): Promise<TaskChangesResponse> =>
    apiClient.get<TaskChangesResponse>(`/tasks/${id}/changes`),

  cleanupWorktree: (id: string): Promise<CleanupWorktreeResponse> =>
    apiClient.post<CleanupWorktreeResponse>(`/tasks/${id}/cleanup-worktree`),

  // PR comments
  getPRComments: (id: string): Promise<PRCommentsResponse> =>
    apiClient.get<PRCommentsResponse>(`/tasks/${id}/pr-comments`),
};

// Standalone specsApi for use with TanStack Query hooks
export const specsApi = {
  getAll: (filters?: { repository_id?: string }) => {
    const params: Record<string, string | undefined> = {};
    if (filters?.repository_id) {
      params.repository_id = filters.repository_id;
    }
    return apiClient.get<Spec[]>("/specs", { params });
  },

  getById: (id: string) => apiClient.get<Spec>(`/specs/${id}`),

  create: (input: CreateSpecInput) => apiClient.post<Spec>("/specs", input),

  update: (id: string, input: UpdateSpecInput) =>
    apiClient.patch<Spec>(`/specs/${id}`, input),

  delete: (id: string) => apiClient.delete<void>(`/specs/${id}`),

  refine: (id: string) =>
    apiClient.post<{ status: string }>(`/specs/${id}/refine`),

  sendFeedback: (id: string, message: string) =>
    apiClient.post<{ status: string }>(`/specs/${id}/feedback`, { message }),

  cancel: (id: string) =>
    apiClient.post<{ status: string }>(`/specs/${id}/cancel`),

  listAttachments: (id: string) =>
    apiClient.get<SpecAttachment[]>(`/specs/${id}/attachments`),

  uploadAttachments: (id: string, files: File[]) => {
    const form = new FormData();
    for (const file of files) form.append("file", file, file.name);
    return apiClient.post<SpecAttachment[]>(`/specs/${id}/attachments`, form);
  },

  deleteAttachment: (id: string, attachmentId: string) =>
    apiClient.delete<void>(`/specs/${id}/attachments/${attachmentId}`),

  confirmBrief: (id: string, brief: string | null) =>
    apiClient.post<Spec>(`/specs/${id}/confirm-brief`, { brief }),

  /** Saves the user's edit of the proposed brief, without confirming it */
  saveBrief: (id: string, brief: string) =>
    apiClient.put<Spec>(`/specs/${id}/brief`, { brief }),

  reopenBrief: (id: string) =>
    apiClient.post<Spec>(`/specs/${id}/reopen-brief`),

  generate: (id: string) =>
    apiClient.post<{ status: string }>(`/specs/${id}/generate`),

  validate: (id: string) =>
    apiClient.post<{ status: string }>(`/specs/${id}/validate`),

  overrideValidation: (id: string) =>
    apiClient.post<Spec>(`/specs/${id}/override-validation`),

  /** Sends the validated spec to Tasks and starts its chain in the checkout. */
  send: (id: string) => apiClient.post<Spec>(`/specs/${id}/send`),

  /** Resumes a failed chain; a 200 may still carry `status: 'failed'`. */
  resume: (id: string, input: { note?: string; keep_changes?: boolean } = {}) =>
    apiClient.post<Spec>(`/specs/${id}/resume`, input),

  cancelChain: (id: string) => apiClient.post<Spec>(`/specs/${id}/cancel-chain`),
};

// Export types for consumers
export type { RequestOptions };

// Export ActionResponse for external use
export type { ActionResponse, CleanupWorktreeResponse };
