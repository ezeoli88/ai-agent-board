'use client'

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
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

/** Uploads one or more files (one `file` multipart field each). */
export function useUploadSpecAttachments() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, files }: { id: string; files: File[] }) =>
      specsApi.uploadAttachments(id, files),
    onSuccess: (_data, { id }) =>
      Promise.all([
        queryClient.invalidateQueries({ queryKey: specKeys.attachments(id) }),
        queryClient.invalidateQueries({ queryKey: specKeys.detail(id) }),
        queryClient.invalidateQueries({ queryKey: specKeys.lists() }),
      ]),
  })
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
