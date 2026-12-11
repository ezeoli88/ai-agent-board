import { z } from 'zod';
import { AgentEffortSchema, AgentTypeSchema } from './agent.schema.js';

// ============================================================================
// Spec Status
// ============================================================================

export const SPEC_STATUSES = [
  'draft',
  'generating',
  'ready',
  'failed',
  'cancelled',
] as const;

export const SpecStatusSchema = z.enum(SPEC_STATUSES);
export type SpecStatus = z.infer<typeof SpecStatusSchema>;

// ============================================================================
// Spec Stage, Brief, Refine
// ============================================================================

export const SPEC_STAGES = ['refine', 'generate', 'validate', 'sent', 'closed'] as const;
export const SpecStageSchema = z.enum(SPEC_STAGES);
export type SpecStage = z.infer<typeof SpecStageSchema>;

/** Agents allowed to run spec stages (minimax/openrouter are rejected by the server). */
export const SPEC_AGENT_TYPES = ['claude-code', 'codex', 'copilot', 'gemini'] as const;
export type SpecAgentType = (typeof SPEC_AGENT_TYPES)[number];

export const BRIEF_CATEGORIES = [
  'problem',
  'user',
  'done_criteria',
  'out_of_scope',
  'constraints',
  'ui_flow',
] as const;
export type BriefCategory = (typeof BRIEF_CATEGORIES)[number];

export const CategoryStateSchema = z.enum(['clear', 'ambiguous', 'missing']);
export type CategoryState = z.infer<typeof CategoryStateSchema>;

export const SecurityFindingSchema = z.object({
  file: z.string(),
  kind: z.string(),
  excerpt: z.string(),
  action: z.string(),
});
export type SecurityFinding = z.infer<typeof SecurityFindingSchema>;

export const BriefStateSchema = z.object({
  categories: z.record(z.enum(BRIEF_CATEGORIES), CategoryStateSchema),
  security_findings: z.array(SecurityFindingSchema).default([]),
});
export type BriefState = z.infer<typeof BriefStateSchema>;

export const RefineMessageSchema = z.object({
  role: z.enum(['agent', 'user']),
  content: z.string(),
  at: z.string(),
});
export type RefineMessage = z.infer<typeof RefineMessageSchema>;

// ============================================================================
// Spec Attachments
// ============================================================================

export const MAX_ATTACHMENT_BYTES = 10 * 1024 * 1024;
export const ALLOWED_ATTACHMENT_EXTENSIONS = [
  '.md',
  '.txt',
  '.html',
  '.htm',
  '.png',
  '.jpg',
  '.jpeg',
  '.pdf',
] as const;

export const SpecAttachmentSchema = z.object({
  id: z.string(),
  spec_id: z.string(),
  filename: z.string(),
  mime_type: z.string(),
  size_bytes: z.number(),
  created_at: z.string(),
});
export type SpecAttachment = z.infer<typeof SpecAttachmentSchema>;

// ============================================================================
// Spec Entity
// ============================================================================

export const SpecSchema = z.object({
  id: z.string(),
  repository_id: z.string(),
  title: z.string(),
  user_input: z.string(),
  draft_spec: z.string().nullable(),
  final_spec: z.string().nullable(),
  agent_type: z.string().nullable().optional(),
  agent_model: z.string().nullable().optional(),
  agent_effort: AgentEffortSchema.nullable().optional(),  // null = provider default
  status: SpecStatusSchema,
  stage: SpecStageSchema,
  brief: z.string().nullable(),
  brief_state: BriefStateSchema.nullable(),
  brief_confirmed_at: z.string().nullable(),
  refine_messages: z.array(RefineMessageSchema),
  task_id: z.string().nullable(),
  created_at: z.string(),
  updated_at: z.string(),
  approved_at: z.string().nullable().optional(),
});
export type Spec = z.infer<typeof SpecSchema>;

// ============================================================================
// Spec Input Schemas
// ============================================================================

export const CreateSpecSchema = z.object({
  repository_id: z.string().min(1, 'Repository is required'),
  user_input: z.string().min(1, 'Description is required'),
  title: z.string().max(200).optional(),
  agent_type: AgentTypeSchema.optional(),
  agent_model: z.string().optional(),
  agent_effort: AgentEffortSchema.nullable().optional(),
});
export type CreateSpecInput = z.infer<typeof CreateSpecSchema>;

export const UpdateSpecSchema = z.object({
  title: z.string().min(1).optional(),
  final_spec: z.string().nullable().optional(),
  agent_effort: AgentEffortSchema.nullable().optional(),
});
export type UpdateSpecInput = z.infer<typeof UpdateSpecSchema>;
