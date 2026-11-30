import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'

import { alertContext, useMessage } from '../components/message-context'

export function useAdminRecords<T extends { id: number }>(
  read: () => Promise<T[]>,
  deleteById: (id: number) => Promise<unknown>,
  deletedMessage: (record: T) => string,
) {
  const [records, setRecords] = useState<T[] | null>(null)
  const [loadError, setLoadError] = useState('')
  const [target, setTarget] = useState<T | null>(null)
  const [deletingId, setDeletingId] = useState<number | null>(null)
  const latestReadRef = useRef(0)
  const deletingRef = useRef(false)
  const message = useMessage()

  const reload = useCallback(async () => {
    const version = ++latestReadRef.current
    setLoadError('')
    try {
      const next = await read()
      if (version === latestReadRef.current) setRecords(next)
    } catch (err) {
      if (version === latestReadRef.current) setLoadError(alertContext(err))
    }
  }, [read])

  useEffect(() => {
    void reload()
    return () => {
      latestReadRef.current += 1
    }
  }, [reload])

  const remove = async (record: T) => {
    if (deletingRef.current) return
    deletingRef.current = true
    setDeletingId(record.id)
    try {
      await deleteById(record.id)
      setRecords((rows) => rows?.filter(({ id }) => id !== record.id) ?? null)
      setTarget(null)
      message.success(deletedMessage(record))
      void reload()
    } catch (err) {
      message.error(alertContext(err))
    } finally {
      deletingRef.current = false
      setDeletingId(null)
    }
  }

  return {
    records,
    loadError,
    reload,
    deletion: {
      target,
      pendingId: deletingId,
      request(record: T, confirm: boolean) {
        if (deletingRef.current) return
        if (confirm) setTarget(record)
        else void remove(record)
      },
      cancel() {
        if (!deletingRef.current) setTarget(null)
      },
      confirm: () => (target ? remove(target) : undefined),
    },
  }
}

export function useAdminSubmit(save: () => Promise<void>) {
  const [busy, setBusy] = useState(false)
  const lockedRef = useRef(false)
  const message = useMessage()
  const onSubmit = async (event: FormEvent) => {
    event.preventDefault()
    if (lockedRef.current) return
    lockedRef.current = true
    setBusy(true)
    try {
      await save()
    } catch (err) {
      message.error(alertContext(err))
    } finally {
      lockedRef.current = false
      setBusy(false)
    }
  }
  return { busy, onSubmit }
}
