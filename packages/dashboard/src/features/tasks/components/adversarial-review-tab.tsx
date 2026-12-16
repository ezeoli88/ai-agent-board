'use client'

import { useEffect, useMemo, useState } from 'react'
import {
  AlertTriangle,
  CheckCircle2,
  Loader2,
  MessageSquare,
  Play,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Wrench,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { useDetectedAgents } from '@/features/setup/hooks/use-detected-agents'
import { isSpecAgentType } from '@/features/specs/lib/spec-agents'
import { AgentConfigFields } from './agent-config-fields'
import { useAgentSelection } from '../hooks/use-agent-selection'
import { useRunAdversarialReview, useToggleAdversarialFinding } from '../hooks/use-adversarial-review'
import { useTaskActions } from '../hooks/use-task-actions'
import { useRunningActions, useIsSendingFeedback } from '../hooks/use-running-actions'
import { useTaskUIStore } from '../stores/task-ui-store'
import { getAgentLabel } from '../utils/agent-display'
import {
  isAdversarialReviewRunning,
  isAdversarialReviewStale,
  shortSha,
} from '../utils/spec-chain'
import type { AdversarialFinding, ReviewSeverity, Task } from '../types'

interface AdversarialReviewTabProps {
  task: Task
  disabled?: boolean
  onSwitchToChat: () => void
}

function severityBadge(severity: ReviewSeverity, resolved: boolean) {
  if (resolved) {
    return {
      label: 'Resuelto',
      className: 'bg-emerald-500/10 text-emerald-700 dark:text-emerald-400 border-emerald-500/30',
    }
  }
  switch (severity) {
    case 'blocker':
      return {
        label: 'Blocker',
        className: 'bg-destructive/10 text-destructive border-destructive/30',
      }
    case 'warning':
      return {
        label: 'Warning',
        className: 'bg-amber-500/10 text-amber-700 dark:text-amber-400 border-amber-500/30',
      }
    case 'nit':
      return {
        label: 'Nit',
        className: 'bg-muted text-muted-foreground border-border',
      }
  }
}

/** Formats selected adversarial findings into a crisp change-request prompt for the implementer. */
export function formatFindingsFixPrompt(findings: AdversarialFinding[]): string {
  const lines = [
    'Please address these findings from the adversarial code review on this branch:',
    '',
  ]
  for (const f of findings) {
    const loc = f.line ? `${f.file}:${f.line}` : f.file
    lines.push(`- [${f.severity.toUpperCase()}] ${f.id} (${loc}) — ${f.title}`)
    lines.push(`  Problem: ${f.detail}`)
    if (f.suggestion) {
      lines.push(`  Suggestion: ${f.suggestion}`)
    }
  }
  return lines.join('\n')
}

/**
 * Adversarial code review tab inside the Spec PR drawer.
 *
 * Lets the user choose provider, model and effort (reusing `AgentConfigFields`
 * filtered to read-only-capable CLIs), run a read-only (`plan_only: true`)
 * audit on the full spec diff, mark findings resolved, and send selected
 * findings to the implementer as a change request.
 */
export function AdversarialReviewTab({
  task,
  disabled = false,
  onSwitchToChat,
}: AdversarialReviewTabProps) {
  const review = task.adversarial_review
  const runningReview = isAdversarialReviewRunning(task)
  const isStale = isAdversarialReviewStale(task)
  const canStart = task.status === 'awaiting_review' && !disabled

  const { data: detectedAgents, isLoading: agentsLoading, isError: agentsError } = useDetectedAgents()
  const reviewAgents = useMemo(
    () => detectedAgents?.filter((a) => isSpecAgentType(a.id)),
    [detectedAgents],
  )
  const lastAgentChoices = useTaskUIStore((state) => state.lastAgentChoices)

  const selection = useAgentSelection({
    agents: reviewAgents,
    initial: {
      agentType: review?.agent_type ?? task.agent_type ?? 'claude-code',
      agentModel: review?.agent_model ?? task.agent_model,
      agentEffort: task.agent_effort,
    },
    remembered: lastAgentChoices,
  })
  const selectedAgentType = isSpecAgentType(selection.selectedAgent?.id)
    ? selection.selectedAgent.id
    : null

  const runReviewMutation = useRunAdversarialReview(task.id)
  const toggleFindingMutation = useToggleAdversarialFinding(task.id)
  const { sendFeedback } = useTaskActions(task.id, task.kind)
  const runningActions = useRunningActions(task.id)
  const isSendingFeedback = useIsSendingFeedback(task.id)

  // Track which findings are checked for "Corregir seleccionados"
  const reviewKey = `${review?.reviewed_at ?? ''}:${review?.commit_sha ?? ''}:${review?.findings.length ?? 0}`
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set())

  useEffect(() => {
    if (review?.status !== 'completed') {
      setSelectedIds(new Set())
      return
    }
    const defaults = new Set(
      review.findings
        .filter((f) => !f.resolved && f.severity !== 'nit')
        .map((f) => f.id),
    )
    setSelectedIds(defaults)
  }, [reviewKey, review?.status, review?.findings])

  const selectedFindings = useMemo(() => {
    if (!review || review.status !== 'completed') return []
    return review.findings.filter((f) => !f.resolved && selectedIds.has(f.id))
  }, [review, selectedIds])

  const isBusy =
    runningReview ||
    runReviewMutation.isPending ||
    runningActions.any ||
    isSendingFeedback

  const handleRunReview = () => {
    runReviewMutation.mutate(
      selectedAgentType
        ? {
            agent_type: selectedAgentType,
            agent_model: selection.agentModel || undefined,
            agent_effort: selection.agentEffort ?? undefined,
          }
        : undefined,
    )
  }

  const handleToggleSelect = (id: string) => {
    setSelectedIds((prev) => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  const handleFixSelected = async () => {
    if (selectedFindings.length === 0) return
    const prompt = formatFindingsFixPrompt(selectedFindings)
    try {
      await sendFeedback.mutateAsync(prompt)
      onSwitchToChat()
    } catch {
      // useTaskActions already shows the error toast
    }
  }

  const reviewerLabel =
    getAgentLabel(review?.agent_type ?? null, review?.agent_model ?? null) ??
    review?.agent_type ??
    'agente'

  const noReviewerReady = !agentsLoading && !selectedAgentType && !agentsError

  return (
    <div className="flex-1 overflow-y-auto p-4 space-y-4">
      {/* Control panel: Provider, Model, Effort + Run button */}
      <div className="rounded-lg border bg-muted/30 p-3.5 space-y-3">
        <div className="space-y-0.5">
          <h3 className="text-sm font-semibold text-foreground">
            Revisión adversarial (solo lectura)
          </h3>
          <p className="text-xs text-muted-foreground">
            Audita el diff completo contra el spec buscando bugs, casos borde y riesgos sin editar archivos.
          </p>
        </div>

        <AgentConfigFields
          selection={selection}
          idPrefix="adversarial-review-"
          disabled={!canStart || isBusy}
        />

        {agentsError && (
          <p className="text-xs text-muted-foreground">
            No se pudieron cargar los agentes instalados; se usará el agente del Spec.
          </p>
        )}

        {noReviewerReady && (
          <p className="text-xs text-muted-foreground">
            No hay ningún agente con modo solo lectura configurado.
          </p>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
          {task.status !== 'awaiting_review' && !runningReview ? (
            <p className="text-xs text-muted-foreground">
              Solo disponible mientras el Spec está en revisión.
            </p>
          ) : (
            <span className="text-xs text-muted-foreground">
              {selectedAgentType && task.agent_type && selectedAgentType !== task.agent_type
                ? 'Cross-model: proveedor distinto al que implementó'
                : 'Modo solo lectura (no modifica archivos)'}
            </span>
          )}

          <Button
            type="button"
            size="sm"
            onClick={handleRunReview}
            disabled={!canStart || isBusy || noReviewerReady}
          >
            {runningReview || runReviewMutation.isPending ? (
              <>
                <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" aria-hidden />
                Revisando…
              </>
            ) : review ? (
              <>
                <RefreshCw className="mr-1.5 h-3.5 w-3.5" aria-hidden />
                Re-ejecutar revisión
              </>
            ) : (
              <>
                <Play className="mr-1.5 h-3.5 w-3.5" aria-hidden />
                Ejecutar revisión
              </>
            )}
          </Button>
        </div>
      </div>

      {/* Running state */}
      {runningReview && (
        <div
          role="status"
          className="rounded-md border border-purple-500/30 bg-purple-500/5 p-4 flex flex-wrap items-center justify-between gap-3"
        >
          <div className="flex items-center gap-2.5">
            <Loader2 className="h-4 w-4 animate-spin text-purple-600 dark:text-purple-400 shrink-0" />
            <div className="text-xs space-y-0.5">
              <p className="font-medium text-foreground">
                Revisión adversarial en curso ({reviewerLabel})
              </p>
              <p className="text-muted-foreground">
                Corriendo en modo read-only sobre el commit{' '}
                {review?.commit_sha ? shortSha(review.commit_sha) : 'actual'}.
              </p>
            </div>
          </div>
          <Button type="button" size="sm" variant="outline" className="h-7 text-xs" onClick={onSwitchToChat}>
            <MessageSquare className="mr-1.5 h-3 w-3" aria-hidden />
            Ver logs en vivo
          </Button>
        </div>
      )}

      {/* Stale warning */}
      {isStale && !runningReview && (
        <div className="rounded-md border border-amber-500/40 bg-amber-500/10 p-3 flex items-start gap-2 text-xs text-amber-800 dark:text-amber-300">
          <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" aria-hidden />
          <p>
            Hubo nuevos commits después de esta revisión (corrió sobre{' '}
            <code className="font-mono">{review?.commit_sha ? shortSha(review.commit_sha) : 'un commit previo'}</code>
            ). Re-ejecutala para validar el estado actual de la rama.
          </p>
        </div>
      )}

      {/* Failed or Canceled state */}
      {review && (review.status === 'failed' || review.status === 'canceled') && !runningReview && (
        <div
          className={cn(
            'rounded-md border p-3.5 text-xs space-y-1',
            review.status === 'failed'
              ? 'border-destructive/40 bg-destructive/5'
              : 'border-border bg-muted/40',
          )}
        >
          <p className="font-medium text-foreground">
            {review.status === 'canceled'
              ? 'La revisión adversarial fue cancelada'
              : 'La revisión adversarial no pudo completarse'}
          </p>
          {review.error && <p className="whitespace-pre-wrap text-muted-foreground">{review.error}</p>}
        </div>
      )}

      {/* Empty state */}
      {!review && !runningReview && (
        <div className="rounded-md border border-dashed p-6 text-center space-y-2">
          <ShieldAlert className="mx-auto h-8 w-8 text-muted-foreground/50" aria-hidden />
          <p className="text-sm font-medium text-foreground">Todavía no se ejecutó una revisión adversarial</p>
          <p className="text-xs text-muted-foreground max-w-sm mx-auto">
            Elegí proveedor, modelo y esfuerzo arriba y hacé click en <strong>Ejecutar revisión</strong> para
            auditar todos los commits antes de mergear.
          </p>
        </div>
      )}

      {/* Completed review */}
      {review?.status === 'completed' && !runningReview && (
        <div className="space-y-3">
          {/* Summary */}
          <div className="rounded-md border bg-card p-3.5 space-y-1.5">
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
              <span className="font-medium text-foreground">
                Resumen del revisor · {reviewerLabel}
              </span>
              {review.commit_sha && (
                <code className="font-mono">commit {shortSha(review.commit_sha)}</code>
              )}
            </div>
            {review.summary && (
              <p className="text-xs leading-relaxed text-foreground whitespace-pre-wrap">{review.summary}</p>
            )}
          </div>

          {review.findings.length === 0 ? (
            <div className="rounded-md border border-emerald-500/30 bg-emerald-500/10 p-4 flex items-center gap-2.5 text-xs text-emerald-800 dark:text-emerald-300">
              <ShieldCheck className="h-5 w-5 shrink-0" aria-hidden />
              <div>
                <p className="font-semibold">Revisión adversarial limpia</p>
                <p className="mt-0.5 opacity-90">
                  No se detectaron bugs bloqueantes ni advertencias en el diff de esta rama.
                </p>
              </div>
            </div>
          ) : (
            <>
              {/* Fix selected bar */}
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-xs font-medium text-muted-foreground">
                  {review.findings.length}{' '}
                  {review.findings.length === 1 ? 'hallazgo encontrado' : 'hallazgos encontrados'}
                </span>
                <Button
                  type="button"
                  size="sm"
                  onClick={handleFixSelected}
                  disabled={!canStart || isBusy || selectedFindings.length === 0}
                  className="h-8 text-xs"
                >
                  {isSendingFeedback ? (
                    <>
                      <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" aria-hidden />
                      Enviando al agente…
                    </>
                  ) : (
                    <>
                      <Wrench className="mr-1.5 h-3.5 w-3.5" aria-hidden />
                      Corregir seleccionados ({selectedFindings.length})
                    </>
                  )}
                </Button>
              </div>

              {/* Findings list */}
              <div className="space-y-2.5">
                {review.findings.map((finding) => {
                  const badge = severityBadge(finding.severity, finding.resolved)
                  const isChecked = !finding.resolved && selectedIds.has(finding.id)
                  const location = finding.line ? `${finding.file}:${finding.line}` : finding.file
                  return (
                    <div
                      key={finding.id}
                      className={cn(
                        'rounded-md border bg-card p-3 space-y-2',
                        finding.resolved && 'opacity-65',
                      )}
                    >
                      <div className="flex items-start gap-2.5">
                        <input
                          type="checkbox"
                          aria-label={`Seleccionar hallazgo ${finding.id}`}
                          checked={isChecked}
                          disabled={finding.resolved || !canStart || isBusy}
                          onChange={() => handleToggleSelect(finding.id)}
                          className="mt-1 h-3.5 w-3.5 shrink-0 rounded accent-primary"
                        />
                        <div className="min-w-0 flex-1 space-y-1">
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex flex-wrap items-center gap-1.5 min-w-0">
                              <span
                                className={cn(
                                  'rounded border px-1.5 py-0.5 text-xs font-medium',
                                  badge.className,
                                )}
                              >
                                {badge.label}
                              </span>
                              <span className="font-mono text-xs text-muted-foreground">{finding.id}</span>
                              <code className="font-mono text-xs text-muted-foreground break-all">
                                {location}
                              </code>
                            </div>

                            <Button
                              type="button"
                              size="sm"
                              variant="ghost"
                              className="h-6 px-2 text-xs text-muted-foreground"
                              disabled={toggleFindingMutation.isPending || runningReview}
                              onClick={() =>
                                toggleFindingMutation.mutate({
                                  findingId: finding.id,
                                  resolved: !finding.resolved,
                                })
                              }
                            >
                              <CheckCircle2 className="mr-1 h-3 w-3" aria-hidden />
                              {finding.resolved ? 'Reabrir' : 'Marcar resuelto'}
                            </Button>
                          </div>

                          <p className="text-xs font-semibold text-foreground">{finding.title}</p>
                          <p className="text-xs leading-relaxed text-muted-foreground whitespace-pre-wrap">
                            {finding.detail}
                          </p>
                          {finding.suggestion && (
                            <p className="text-xs leading-relaxed text-foreground">
                              <span className="font-medium">Sugerencia: </span>
                              {finding.suggestion}
                            </p>
                          )}
                        </div>
                      </div>
                    </div>
                  )
                })}
              </div>
            </>
          )}
        </div>
      )}
    </div>
  )
}
