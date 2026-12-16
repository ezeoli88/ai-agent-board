'use client'

import { useEffect, useCallback, useMemo, useRef, useSyncExternalStore } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { generateId } from '@/lib/utils'
import { getAuthToken } from '@/lib/auth'
import { refreshTaskChange } from './invalidate-task'
import { setStreamLost } from './stream-connection'
import { useTaskUIStore } from '../stores/task-ui-store'
import { isCancelMessage } from '../utils/cancellation'
import { isTerminalStatus } from '../types'
import type {
  LogEntry,
  TaskStatus,
  SSEConnectionStatus,
  SSELogEvent,
  SSEStatusEvent,
  SSETimeoutWarningEvent,
  SSEAwaitingReviewEvent,
  SSECompleteEvent,
  SSEErrorEvent,
  SSEPRCommentEvent,
  PRComment,
} from '../types'
import type { ChatMessageEvent, ToolActivityEvent } from '@dash-agent/shared'

// Re-export SSEConnectionStatus as ConnectionStatus for backwards compatibility
export type ConnectionStatus = SSEConnectionStatus;

interface UseTaskSSEOptions {
  taskId: string;
  enabled?: boolean;
  onStatusChange?: (status: TaskStatus) => void;
  onComplete?: (prUrl: string) => void;
  onError?: (message: string) => void;
  /** Every error the stream tells of, the user's cancellations too: where a run stopped. */
  onErrorEvent?: (error: SSEErrorNotice) => void;
  onTimeoutWarning?: (message: string, expiresAt: string) => void;
  onPRComment?: (comment: PRComment) => void;
  onChatMessage?: (event: ChatMessageEvent) => void;
  onToolActivity?: (event: ToolActivityEvent) => void;
  /** A stream opened: it replays the task's history before anything new. */
  onOpen?: () => void;
}

/** An `error` event: why a run stopped, and whether the user stopped it. */
export interface SSEErrorNotice {
  message: string;
  canceled: boolean;
  /** From the history the connection replays: an earlier run's stop, already told. */
  replayed: boolean;
  /** What the task became, when the replayed history has it. */
  status?: TaskStatus;
}

interface ConnectOptions {
  taskId: string;
  enabled: boolean;
  onLog: (log: LogEntry) => void;
  onStatusChange?: (status: TaskStatus) => void;
  onComplete?: (prUrl: string) => void;
  onError?: (message: string) => void;
  onErrorEvent?: (error: SSEErrorNotice) => void;
  onTimeoutWarning?: (message: string, expiresAt: string) => void;
  onPRComment?: (comment: PRComment) => void;
  onChatMessage?: (event: ChatMessageEvent) => void;
  onToolActivity?: (event: ToolActivityEvent) => void;
  onOpen?: () => void;
  invalidateQueries: () => void;
}

// Connection manager class to handle SSE connections outside of React render cycle
function createSSEConnectionManager() {
  let eventSource: EventSource | null = null;
  let reconnectTimeout: ReturnType<typeof setTimeout> | null = null;
  let status: ConnectionStatus = 'disconnected';
  // The task whose stream lost the server and tries again, from the drop until a stream opens.
  // The tries in between are 'connecting' and 'error' in turn: it stays lost through them.
  let lostTaskId: string | null = null;
  const listeners = new Set<() => void>();
  // The key of this stream in the registry the task's views read
  const stream = {};

  function setStatus(newStatus: ConnectionStatus) {
    status = newStatus;
    listeners.forEach(listener => listener());
  }

  function setLost(taskId: string | null) {
    if (lostTaskId === taskId) return;
    lostTaskId = taskId;
    setStreamLost(stream, taskId);
    listeners.forEach(listener => listener());
  }

  function closeStream() {
    if (reconnectTimeout) {
      clearTimeout(reconnectTimeout);
      reconnectTimeout = null;
    }
    if (eventSource) {
      eventSource.close();
      eventSource = null;
    }
  }

  function disconnect() {
    closeStream();
    setLost(null);
    setStatus('disconnected');
  }

  function connect(options: ConnectOptions) {
    const { taskId, enabled, onLog, onStatusChange, onComplete, onError, onErrorEvent, onTimeoutWarning, onPRComment, onChatMessage, onToolActivity, onOpen, invalidateQueries } = options;

    if (!enabled || !taskId) return;

    // Close the existing connection. A stream that lost the server is still lost until this one opens.
    closeStream();

    // The last one this connection reported
    let taskStatus: TaskStatus | null = null;
    setStatus('connecting');

    const baseUrl = import.meta.env.VITE_API_BASE_URL || window.location.origin;
    const authToken = getAuthToken();
    const tokenParam = authToken ? `?token=${encodeURIComponent(authToken)}` : '';
    const url = `${baseUrl}/api/tasks/${taskId}/logs${tokenParam}`;

    try {
      const es = new EventSource(url);
      eventSource = es;

      es.onopen = () => {
        setLost(null);
        setStatus('connected');
        onOpen?.();
      };

      // Handle 'log' event - new log entry from agent execution
      es.addEventListener('log', (event) => {
        try {
          const parsed = JSON.parse(event.data) as SSELogEvent['data'];
          onLog({
            id: generateId(),
            timestamp: parsed.timestamp,
            level: parsed.level,
            message: parsed.message,
            data: parsed.data,
          });
        } catch (e) {
          console.error('Failed to parse log event:', e);
        }
      });

      // Handle 'status' event - task status changed
      es.addEventListener('status', (event) => {
        try {
          const parsed = JSON.parse(event.data) as SSEStatusEvent['data'];
          taskStatus = parsed.status;
          onStatusChange?.(parsed.status);
          invalidateQueries();
        } catch (e) {
          console.error('Failed to parse status event:', e);
        }
      });

      // Handle 'timeout_warning' event - agent is about to timeout
      es.addEventListener('timeout_warning', (event) => {
        try {
          const parsed = JSON.parse(event.data) as SSETimeoutWarningEvent['data'];
          onTimeoutWarning?.(parsed.message, parsed.expires_at);
        } catch (e) {
          console.error('Failed to parse timeout_warning event:', e);
        }
      });

      // Handle 'awaiting_review' event - agent needs user review
      es.addEventListener('awaiting_review', (event) => {
        try {
          const parsed = JSON.parse(event.data) as SSEAwaitingReviewEvent['data'];
          // Add as a special log entry
          onLog({
            id: generateId(),
            timestamp: new Date().toISOString(),
            level: 'agent',
            message: parsed.message,
          });
          invalidateQueries();
        } catch (e) {
          console.error('Failed to parse awaiting_review event:', e);
        }
      });

      // Handle 'complete' event - task execution completed successfully. The stream goes on:
      // a task with a PR can run again.
      es.addEventListener('complete', (event) => {
        try {
          const parsed = JSON.parse(event.data) as SSECompleteEvent['data'];
          onComplete?.(parsed.pr_url ?? '');
          invalidateQueries();
        } catch (e) {
          console.error('Failed to parse complete event:', e);
        }
      });

      // Handle 'error' event - task execution failed, or the user canceled it
      es.addEventListener('error', (event) => {
        try {
          const parsed = JSON.parse((event as MessageEvent).data) as SSEErrorEvent['data'];
          // Where an earlier run stopped, from the history: shown in its place, not reported again
          if (parsed.replayed) {
            const canceled = parsed.status === 'canceled' || isCancelMessage(parsed.message);
            onErrorEvent?.({ message: parsed.message, canceled, replayed: true, status: parsed.status });
            return;
          }
          // Don't trigger onError for canceled tasks - the cancel action already shows a toast.
          // Live, the error comes before the status, so its message tells. The history of a
          // canceled task has the status first, and any message (why it had failed before).
          const isCanceled =
            parsed.code === 'CANCELLED' || taskStatus === 'canceled' || isCancelMessage(parsed.message);
          if (!isCanceled) {
            onError?.(parsed.message);
          }
          onErrorEvent?.({ message: parsed.message, canceled: isCanceled, replayed: false });
          // Invalidate queries so task.error is fetched and displayed in the UI
          invalidateQueries();
        } catch {
          // Connection error, not a data error - handled by onerror
        }
      });

      // Handle 'pr_comment' event - new comment on PR
      es.addEventListener('pr_comment', (event) => {
        try {
          const parsed = JSON.parse(event.data) as SSEPRCommentEvent['data'];
          onPRComment?.(parsed.comment);
        } catch (e) {
          console.error('Failed to parse pr_comment event:', e);
        }
      });

      // Handle 'chat_message' event - chat message from agent or user
      es.addEventListener('chat_message', (event: MessageEvent) => {
        try {
          const data = JSON.parse(event.data) as ChatMessageEvent;
          onChatMessage?.(data);
          // Also add assistant messages to the log stream
          if (data.role === 'assistant' && data.content) {
            onLog({
              id: generateId(),
              timestamp: data.timestamp || new Date().toISOString(),
              level: 'agent',
              message: data.content,
            });
          }
        } catch { /* ignore */ }
      });

      // Handle 'tool_activity' event - tool call badge
      es.addEventListener('tool_activity', (event: MessageEvent) => {
        try {
          const data = JSON.parse(event.data) as ToolActivityEvent;
          onToolActivity?.(data);
        } catch { /* ignore */ }
      });

      es.onerror = (event) => {
        // The server's own 'error' events come here too. They end a run, not the stream,
        // which also carries the next run.
        if (event instanceof MessageEvent) return;
        es.close();
        // The server ends the stream of a finished task once it has replayed its history.
        // Connecting again would only replay it again, with its toast.
        if (taskStatus && isTerminalStatus(taskStatus)) {
          setLost(null);
          setStatus('disconnected');
          return;
        }
        // Lost the server: what the task's views show may be out of date until it is back
        setLost(taskId);
        setStatus('error');
        // Auto-reconnect after 3 seconds
        reconnectTimeout = setTimeout(() => {
          if (enabled) connect(options);
        }, 3000);
      };
    } catch (e) {
      console.error('Failed to create EventSource:', e);
      setStatus('error');
    }
  }

  return {
    connect,
    disconnect,
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    getSnapshot: () => status,
    isLost: () => lostTaskId !== null,
  };
}

export function useTaskSSE(options: UseTaskSSEOptions) {
  const { taskId, enabled = true, onStatusChange, onComplete, onError, onErrorEvent, onTimeoutWarning, onPRComment, onChatMessage, onToolActivity, onOpen } = options;
  const queryClient = useQueryClient();

  // Use Zustand store for logs persistence across tab switches
  const { taskLogs, addTaskLog, clearTaskLogs } = useTaskUIStore();
  const logs = taskLogs[taskId] || [];

  // Store callbacks in a ref so SSE event handlers always call the latest version
  // without causing the connectOptions memo (and thus the effect) to re-run.
  const callbacksRef = useRef({ onStatusChange, onComplete, onError, onErrorEvent, onTimeoutWarning, onPRComment, onChatMessage, onToolActivity, onOpen });
  callbacksRef.current = { onStatusChange, onComplete, onError, onErrorEvent, onTimeoutWarning, onPRComment, onChatMessage, onToolActivity, onOpen };

  // Create stable manager instance using useMemo
  const manager = useMemo(() => createSSEConnectionManager(), []);

  // Use useSyncExternalStore to subscribe to connection status
  const connectionStatus = useSyncExternalStore(
    manager.subscribe,
    manager.getSnapshot,
    () => 'disconnected' as ConnectionStatus
  );

  // True from a dropped connection until a stream opens again: the server may not get an action
  const connectionLost = useSyncExternalStore(manager.subscribe, manager.isLost, () => false);

  // Memoize connect options — only depends on stable values (taskId, enabled,
  // queryClient, addTaskLog). Callbacks are accessed via callbacksRef so they
  // never trigger a reconnection when callers pass new arrow functions.
  const connectOptions = useMemo((): ConnectOptions => ({
    taskId,
    enabled,
    onLog: (log) => addTaskLog(taskId, log),
    onStatusChange: (status) => callbacksRef.current.onStatusChange?.(status),
    onComplete: (prUrl) => callbacksRef.current.onComplete?.(prUrl),
    onError: (message) => callbacksRef.current.onError?.(message),
    onErrorEvent: (error) => callbacksRef.current.onErrorEvent?.(error),
    onTimeoutWarning: (message, expiresAt) => callbacksRef.current.onTimeoutWarning?.(message, expiresAt),
    onPRComment: (comment) => callbacksRef.current.onPRComment?.(comment),
    onChatMessage: (event) => callbacksRef.current.onChatMessage?.(event),
    onToolActivity: (event) => callbacksRef.current.onToolActivity?.(event),
    onOpen: () => callbacksRef.current.onOpen?.(),
    // One refetch for all the news of a change: the server tells of it in several events
    invalidateQueries: () => void refreshTaskChange(queryClient, taskId),
  }), [taskId, enabled, queryClient, addTaskLog]);

  // Keep a ref to connectOptions so reconnect() always uses the latest value
  const connectOptionsRef = useRef(connectOptions);
  connectOptionsRef.current = connectOptions;

  // Connect/disconnect effect
  useEffect(() => {
    if (!enabled || !taskId) {
      manager.disconnect();
      return;
    }

    manager.connect(connectOptions);

    return () => {
      manager.disconnect();
    };
  }, [taskId, enabled, manager, connectOptions]);

  const clearLogs = useCallback(() => {
    clearTaskLogs(taskId);
  }, [taskId, clearTaskLogs]);

  const addLog = useCallback((entry: Omit<LogEntry, 'id'>) => {
    addTaskLog(taskId, {
      id: generateId(),
      ...entry
    });
  }, [taskId, addTaskLog]);

  const reconnect = useCallback(() => {
    manager.connect(connectOptionsRef.current);
  }, [manager]);

  const disconnect = useCallback(() => {
    manager.disconnect();
  }, [manager]);

  return {
    logs,
    connectionStatus,
    connectionLost,
    clearLogs,
    addLog,
    reconnect,
    disconnect,
  };
}
