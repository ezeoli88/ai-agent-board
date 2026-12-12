import { z } from 'zod';

// ============================================================================
// Agent Type Schemas
// ============================================================================

/**
 * Supported CLI agent types
 */
export const AgentTypeSchema = z.enum(['claude-code', 'codex', 'gemini', 'copilot', 'openrouter', 'minimax']);
export type AgentType = z.infer<typeof AgentTypeSchema>;

/**
 * Agent types list for UI iteration
 */
export const AGENT_TYPES = ['claude-code', 'codex', 'gemini', 'copilot', 'openrouter', 'minimax'] as const;

// ============================================================================
// Agent Effort Schemas
// ============================================================================

/**
 * Reasoning effort vocabulary shared by every provider, ordered low -> high.
 * Each model only supports a subset (see `AgentModel.effort_levels`).
 */
export const AGENT_EFFORTS = ['minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra'] as const;

/**
 * Reasoning effort level. `null` on a task/spec means "Default": no effort flag
 * is passed and the CLI/provider uses its own configuration.
 */
export const AgentEffortSchema = z.enum(AGENT_EFFORTS);
export type AgentEffort = z.infer<typeof AgentEffortSchema>;

// ============================================================================
// Agent Model Schemas
// ============================================================================

/**
 * Model available for an agent
 */
export const AgentModelSchema = z.object({
  id: z.string(),
  name: z.string(),
  description: z.string().optional(),
  /**
   * Effort levels supported by this model, ordered low -> high.
   * Absent or empty means the model does not support choosing an effort.
   */
  effort_levels: z.array(AgentEffortSchema).optional(),
  /** Effort the provider uses when none is specified (display only). */
  default_effort: AgentEffortSchema.nullable().optional(),
});
export type AgentModel = z.infer<typeof AgentModelSchema>;

// ============================================================================
// Detected Agent Schemas
// ============================================================================

/**
 * Detected agent information from CLI detection
 */
export const DetectedAgentSchema = z.object({
  id: AgentTypeSchema,
  name: z.string(),
  installed: z.boolean(),
  version: z.string().nullable(),
  authenticated: z.boolean(),
  models: z.array(AgentModelSchema),
  /** Warning to show when this agent is selected (e.g. unsupported account types). */
  notice: z.string().nullable().optional(),
});
export type DetectedAgent = z.infer<typeof DetectedAgentSchema>;

/**
 * Response schema for detected agents endpoint
 */
export const DetectedAgentsResponseSchema = z.object({
  agents: z.array(DetectedAgentSchema),
});
export type DetectedAgentsResponse = z.infer<typeof DetectedAgentsResponseSchema>;
