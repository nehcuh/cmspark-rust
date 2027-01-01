// Composer file ingest — cut out of App.tsx InputArea in #321 PR-7.
// Pure move: selected-files state, dest-ack cache, paste/drag/drop/file-input.

import { useCallback, useEffect, useRef, useState } from "react"
import type { FileAttachment } from "../types"
import { useAgentStore } from "../store/agentStore"
import {
  attachmentOwnerKey,
  bumpGenerationForThread,
  createThreadAttachmentState,
  filesForThread,
  generationForThread,
  reconcileUploadClears,
  removeFileForThread,
  resolveIngestCompletion,
  setFilesForThread,
} from "../utils/composer-attachments"
import {
  IMAGE_GIF_SHRINK_FIRST,
  IMAGE_MAX_DECODED,
  checkComposerImageCaps,
  classifyDrop,
  compressImageBlob,
  imageTypeRefuseReason,
  isAllowlistedImageMime,
  mimeForIncomingFile,
  needsCompress,
  nextFileErrorAfterIngest,
  pasteImageDisplayName,
} from "../utils/image-compose"

export type UseComposerIngestOpts = {
  ingestBlocked: boolean
  onRead?: (files: FileAttachment[]) => void
  textRef: { current: string }
  draftRevisionRef?: { current: number }
}

export function useComposerIngest({
  ingestBlocked,
  onRead,
  textRef,
  draftRevisionRef,
}: UseComposerIngestOpts) {
  const { state } = useAgentStore()
  const activeThreadKey = attachmentOwnerKey(state.activeThreadId)
  const activeThreadKeyRef = useRef(activeThreadKey)
  activeThreadKeyRef.current = activeThreadKey
  const [attachmentState, setAttachmentState] = useState(() =>
    createThreadAttachmentState(state.composerUploadClearByThread),
  )
  // Always mutated synchronously by every state transition BEFORE scheduling React render
  // so concurrent Promise microtasks never observe a stale generation (`R20-P2-04`).
  const attachmentStateRef = useRef(attachmentState)
  const selectedFiles = filesForThread(attachmentState, state.activeThreadId)
  const setSelectedFiles = useCallback(
    (updater: FileAttachment[] | ((prev: FileAttachment[]) => FileAttachment[])) => {
      const owner = activeThreadKeyRef.current
      const next = setFilesForThread(attachmentStateRef.current, owner, updater)
      attachmentStateRef.current = next
      setAttachmentState(next)
    },
    [],
  )
  const [fileError, setFileError] = useState("")
  const [destAck, setDestAck] = useState("")
  const [dragOver, setDragOver] = useState(false)
  const fileInputRef = useRef<HTMLInputElement>(null)
  const selectedFilesRef = useRef(selectedFiles)
  selectedFilesRef.current = selectedFiles
  const dragDepthRef = useRef(0)
  const ingestBlockedRef = useRef(ingestBlocked)
  ingestBlockedRef.current = ingestBlocked
  const destAckRef = useRef<Record<string, string>>({})
  const gestureSendRef = useRef<(files: FileAttachment[]) => void>(() => {})
  useEffect(() => {
    try {
      chrome.storage.local.get(null, (all) => {
        if (chrome.runtime.lastError) return
        const next: Record<string, string> = {}
        for (const [k, v] of Object.entries(all || {})) {
          if (k.startsWith("cmspark.imageDestAck.")) next[k] = String(v ?? "")
        }
        destAckRef.current = { ...next, ...destAckRef.current }
      })
    } catch {
      /* ignore */
    }
  }, [])
  useEffect(() => {
    const next = reconcileUploadClears(
      attachmentStateRef.current,
      state.composerUploadClearByThread,
    )
    if (next !== attachmentStateRef.current) {
      attachmentStateRef.current = next
      setAttachmentState(next)
    }
  }, [state.composerUploadClearByThread])
  const readFileAsBase64 = (blob: Blob): Promise<string> =>
    new Promise((resolve, reject) => {
      const reader = new FileReader()
      reader.onload = () => {
        const result = reader.result as string
        resolve(result.split(",")[1] || "")
      }
      reader.onerror = () => reject(reader.error)
      reader.readAsDataURL(blob)
    })

  const addIncomingFiles = async (
    list: File[],
    opts: { fromGesture?: boolean; fromPaste?: boolean },
  ) => {
    if (ingestBlockedRef.current) return
    // Capture owning thread, bucket generation, and originating draft text/revision
    // BEFORE async FileReader/compression so switching threads, submitting text-only,
    // clearing, or editing the draft mid-read can never leak or auto-submit (`R18-P1-08`, `R25-P1-02`).
    const ownerKey = activeThreadKeyRef.current
    const startGen = generationForThread(attachmentStateRef.current, ownerKey)
    const startDraftText = textRef.current
    const startDraftRevision = draftRevisionRef?.current ?? 0
    const maxDocSize = 10 * 1024 * 1024
    const incoming: FileAttachment[] = []
    let addedImages = 0
    let refuse: string | undefined
    // F5: first per-file rejection survives the post-loop banner merge —
    // otherwise a mixed batch (some accepted, some refused) erases the error
    // and the refused files vanish silently.
    let firstErr: string | undefined
    for (const file of list) {
      const type = mimeForIncomingFile(file.name, file.type)
      const refuseReason = imageTypeRefuseReason(type)
      if (refuseReason) {
        refuse = refuseReason
        continue
      }
      const isImage = isAllowlistedImageMime(type)
      if (!isImage && file.size > maxDocSize) {
        if (!firstErr) firstErr = `文件 "${file.name}" 超过 10MB 限制`
        continue
      }
      if (isImage && file.size > IMAGE_MAX_DECODED && /^image\/gif$/i.test(type.split(";")[0].trim())) {
        if (!firstErr) firstErr = IMAGE_GIF_SHRINK_FIRST
        continue
      }
      try {
        let working: Blob = file
        let workingType = type
        let compressed = false
        if (isImage && needsCompress(file.size)) {
          const result = await compressImageBlob(file)
          working = result.blob
          workingType = result.blob.type || type
          compressed = result.compressed
        } else if (isImage) {
          // Dimension-only compress when canvas can decode (no-op in node).
          try {
            const result = await compressImageBlob(file)
            working = result.blob
            workingType = result.blob.type || type
            compressed = result.compressed
          } catch {
            working = file
          }
        }
        const base64 = await readFileAsBase64(working)
        const name = opts.fromPaste
          ? pasteImageDisplayName(file.name)
          : file.name || pasteImageDisplayName("")
        incoming.push({
          name,
          type: workingType,
          size: working.size,
          content: base64,
          ...(compressed ? { compressed: true } : {}),
        })
        if (isImage) addedImages += 1
      } catch (err) {
        const msg = err instanceof Error ? err.message : "添加文件失败"
        if (!firstErr) firstErr = msg
      }
    }
    if (incoming.length === 0) {
      if (activeThreadKeyRef.current === ownerKey) {
        const err = nextFileErrorAfterIngest({ refuse, loopErr: firstErr })
        if (err) setFileError(err)
      }
      return
    }

    const currentForOwner = filesForThread(attachmentStateRef.current, ownerKey)
    if (generationForThread(attachmentStateRef.current, ownerKey) !== startGen) {
      return
    }
    const candidateFiles = [...currentForOwner, ...incoming]
    const capErr = checkComposerImageCaps(candidateFiles.filter((f) => isAllowlistedImageMime(f.type)))
    if (activeThreadKeyRef.current === ownerKey) {
      setFileError(nextFileErrorAfterIngest({ refuse, capErr, loopErr: firstErr }))
    }
    if (capErr) return
    const completed = resolveIngestCompletion({
      state: attachmentStateRef.current,
      ownerKey,
      activeOwnerKey: activeThreadKeyRef.current,
      startGen,
      startDraftText,
      currentDraftText: textRef.current,
      startDraftRevision,
      currentDraftRevision: draftRevisionRef?.current ?? 0,
      incoming,
      fromGesture: !!opts.fromGesture,
      addedImages,
    })
    if (!completed) return
    onRead?.(incoming)
    attachmentStateRef.current = completed.state
    setAttachmentState(completed.state)
    if (activeThreadKeyRef.current === ownerKey) {
      selectedFilesRef.current = completed.files
      // Mixed send: typed text + gesture-added images → auto-send ONLY when
      // still on owning thread AND bound to the originating draft revision (`R25-P1-02`).
      if (completed.shouldAutoSend) {
        gestureSendRef.current(completed.files)
      }
    }
  }

  const handleFileSelect = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = e.target.files
    if (!files) return
    await addIncomingFiles(Array.from(files), { fromGesture: false })
    e.target.value = ""
  }

  const handleComposerPaste = (e: React.ClipboardEvent) => {
    if (e.defaultPrevented) return
    if (ingestBlockedRef.current) return
    const items = e.clipboardData?.items
    if (!items) return
    const imageFiles: File[] = []
    for (let i = 0; i < items.length; i++) {
      const item = items[i]
      if (item.kind !== "file") continue
      const f = item.getAsFile()
      if (!f) continue
      const type = mimeForIncomingFile(f.name, item.type || f.type)
      if (isAllowlistedImageMime(type) || type.startsWith("image/")) {
        imageFiles.push(f)
      }
    }
    if (imageFiles.length === 0) return
    // Keep typed text. Do not let the browser insert an HTML <img>.
    e.preventDefault()
    void addIncomingFiles(imageFiles, { fromGesture: true, fromPaste: true })
  }

  const handleComposerDragOver = (e: React.DragEvent) => {
    e.preventDefault()
    if (ingestBlockedRef.current) {
      e.dataTransfer.dropEffect = "none"
      return
    }
    e.dataTransfer.dropEffect = "copy"
    setDragOver(true)
  }

  const handleComposerDragEnter = (e: React.DragEvent) => {
    e.preventDefault()
    if (ingestBlockedRef.current) return
    dragDepthRef.current += 1
    setDragOver(true)
  }

  const handleComposerDragLeave = (e: React.DragEvent) => {
    e.preventDefault()
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1)
    if (dragDepthRef.current === 0) setDragOver(false)
  }

  const handleComposerDrop = (e: React.DragEvent) => {
    dragDepthRef.current = 0
    setDragOver(false)
    if (ingestBlockedRef.current) {
      e.preventDefault()
      return
    }
    e.preventDefault()
    const types = Array.from(e.dataTransfer?.types || [])
    const rawFiles = Array.from(e.dataTransfer?.files || [])
    const verdict = classifyDrop(
      types,
      rawFiles.map((f) => ({ type: f.type, size: f.size, name: f.name })),
    )
    if (verdict.ok === false) {
      setFileError(verdict.error)
      return
    }
    // NEVER fetch — only local File objects from the drop.
    void addIncomingFiles(rawFiles, { fromGesture: true })
  }

  const removeFile = useCallback((idx: number) => {
    const owner = activeThreadKeyRef.current
    const next = removeFileForThread(attachmentStateRef.current, owner, idx)
    attachmentStateRef.current = next
    setAttachmentState(next)
  }, [])

  const markUploadDispatched = useCallback((threadId?: string | null) => {
    const owner = threadId ? attachmentOwnerKey(threadId) : activeThreadKeyRef.current
    const next = bumpGenerationForThread(attachmentStateRef.current, owner)
    attachmentStateRef.current = next
    setAttachmentState(next)
  }, [])

  return {
    selectedFiles,
    setSelectedFiles,
    selectedFilesRef,
    fileError,
    setFileError,
    destAck,
    setDestAck,
    destAckRef,
    dragOver,
    fileInputRef,
    handleFileSelect,
    handleComposerPaste,
    handleComposerDragOver,
    handleComposerDragEnter,
    handleComposerDragLeave,
    handleComposerDrop,
    removeFile,
    markUploadDispatched,
    gestureSendRef,
  }
}
