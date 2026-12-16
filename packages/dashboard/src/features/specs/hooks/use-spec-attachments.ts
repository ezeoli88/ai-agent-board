'use client'

import { useIsMutating, useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { specsApi } from '@/lib/api-client'
import { specKeys } from './query-keys'

/** Lists the attachments of a spec. Disabled while `specId` is null. */
export function useSpecAttachments(specId: string | null) {
  return useQuery({
    queryKey: specKeys.attachments(specId ?? ''),
    queryFn: () => specsApi.listAttachments(specId!),
    enabled: !!specId,
  })
}

const UPLOAD_KEY = ['specs', 'upload-attachments'] as const

interface UploadVariables {
  id: string
  files: File[]
}

/** Uploads one or more files (one `file` multipart field each). */
export function useUploadSpecAttachments() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationKey: UPLOAD_KEY,
    mutationFn: ({ id, files }: UploadVariables) =>
      specsApi.uploadAttachments(id, files),
    onSuccess: (_data, { id }) =>
      Promise.all([
        queryClient.invalidateQueries({ queryKey: specKeys.attachments(id) }),
        queryClient.invalidateQueries({ queryKey: specKeys.detail(id) }),
        queryClient.invalidateQueries({ queryKey: specKeys.lists() }),
      ]),
  })
}

/**
 * True while files of this spec upload, whichever component started it. A run
 * gets the files that the server has when the run is asked for, so whatever
 * starts one has to wait.
 */
export function useIsUploadingSpecAttachments(specId: string): boolean {
  return (
    useIsMutating({
      mutationKey: UPLOAD_KEY,
      predicate: ({ state }) => (state.variables as UploadVariables | undefined)?.id === specId,
    }) > 0
  )
}

export function useDeleteSpecAttachment() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, attachmentId }: { id: string; attachmentId: string }) =>
      specsApi.deleteAttachment(id, attachmentId),
    onSuccess: (_data, { id }) =>
      Promise.all([
        queryClient.invalidateQueries({ queryKey: specKeys.attachments(id) }),
        queryClient.invalidateQueries({ queryKey: specKeys.detail(id) }),
        queryClient.invalidateQueries({ queryKey: specKeys.lists() }),
      ]),
  })
}
