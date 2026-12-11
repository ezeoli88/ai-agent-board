export type {
  Spec,
  SpecStatus,
  SpecStage,
  SpecAgentType,
  SpecAttachment,
  BriefCategory,
  BriefState,
  CategoryState,
  RefineMessage,
  SecurityFinding,
  GeneratedTask,
  ValidationGap,
  Validation,
  ValidationOverride,
  CreateSpecInput,
  UpdateSpecInput,
} from '@dash-agent/shared'
export {
  SPEC_STATUSES,
  SPEC_STAGES,
  SPEC_AGENT_TYPES,
  BRIEF_CATEGORIES,
  GAP_KINDS,
  GAP_ARTIFACTS,
  MAX_ATTACHMENT_BYTES,
  ALLOWED_ATTACHMENT_EXTENSIONS,
} from '@dash-agent/shared'
import type { SpecStatus } from '@dash-agent/shared'

export const SPEC_STATUS_LABELS: Record<SpecStatus, string> = {
  draft: 'Draft',
  generating: 'Generating',
  ready: 'Ready',
  failed: 'Failed',
  cancelled: 'Cancelled',
}

