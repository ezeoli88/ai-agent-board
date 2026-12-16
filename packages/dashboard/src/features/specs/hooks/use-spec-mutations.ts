'use client'

import { useIsMutating, useMutation, useQueryClient } from '@tanstack/react-query'
import { specsApi } from '@/lib/api-client'
import { useDraftStore } from '@/stores/draft-store'
import { specKeys } from './query-keys'
import type { CreateSpecInput, UpdateSpecInput } from '../types'

const CREATE_KEY = ['specs', 'create'] as const

/** True while a spec is being created, also by a New Spec dialog that the user has left. */
export function useIsCreatingSpec(): boolean {
  return useIsMutating({ mutationKey: CREATE_KEY }) > 0
}

export function useCreateSpec() {
  const queryClient = useQueryClient()
  const discardDraft = useDraftStore((state) => state.discard)
  return useMutation({
    mutationKey: CREATE_KEY,
    mutationFn: (input: CreateSpecInput) => specsApi.create(input),
    onSuccess: (_spec, { repository_id }) => {
      // Before the refetch: the spec exists, so a reload now must not offer its idea again
      discardDraft(`new-spec:${repository_id}`)
      return queryClient.invalidateQueries({ queryKey: specKeys.all })
    },
  })
}

export function useUpdateSpec() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, input }: { id: string; input: UpdateSpecInput }) =>
      specsApi.update(id, input),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: specKeys.all }),
  })
}

export function useDeleteSpec() {
  const queryClient = useQueryClient()
  const discardDraft = useDraftStore((state) => state.discard)
  return useMutation({
    mutationFn: (id: string) => specsApi.delete(id),
    // Drop the deleted spec's detail instead of invalidating it: a refetch
    // would only return 404.
    onSuccess: (_data, id) => {
      discardDraft(`spec-refine:${id}`)
      discardDraft(`spec-adjust:${id}`)
      queryClient.removeQueries({ queryKey: specKeys.detail(id) })
      return queryClient.invalidateQueries({ queryKey: specKeys.lists() })
    },
  })
}
