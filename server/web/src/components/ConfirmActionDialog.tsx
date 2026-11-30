import Button from '@mui/material/Button'
import Dialog from '@mui/material/Dialog'
import DialogActions from '@mui/material/DialogActions'
import DialogContent from '@mui/material/DialogContent'
import DialogTitle from '@mui/material/DialogTitle'
import { useId, useRef } from 'react'

export function ConfirmActionDialog({
  title,
  description,
  onCancel,
  onConfirm,
  busy,
  confirmLabel = '确认删除',
}: {
  title: string
  description: string
  onCancel: () => void | Promise<void>
  onConfirm: () => void | Promise<void>
  busy: boolean
  confirmLabel?: string
}) {
  const id = useId()
  const confirmingRef = useRef(false)
  const cancel = () => {
    if (!busy && !confirmingRef.current) void onCancel()
  }
  const confirm = async () => {
    if (busy || confirmingRef.current) return
    confirmingRef.current = true
    try {
      await onConfirm()
    } finally {
      confirmingRef.current = false
    }
  }

  return (
    <Dialog
      open
      fullWidth
      maxWidth="xs"
      aria-labelledby={`${id}-title`}
      aria-describedby={`${id}-description`}
      onClose={cancel}
    >
      <DialogTitle id={`${id}-title`}>{title}</DialogTitle>
      <DialogContent id={`${id}-description`} sx={{ overflowWrap: 'anywhere' }}>
        {description}
      </DialogContent>
      <DialogActions>
        <Button autoFocus variant="outlined" disabled={busy} onClick={cancel}>
          取消
        </Button>
        <Button color="error" disabled={busy} onClick={() => void confirm()}>
          {busy ? '处理中…' : confirmLabel}
        </Button>
      </DialogActions>
    </Dialog>
  )
}
