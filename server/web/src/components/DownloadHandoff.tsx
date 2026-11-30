import Button from '@mui/material/Button'
import Dialog from '@mui/material/Dialog'
import DialogActions from '@mui/material/DialogActions'
import DialogContent from '@mui/material/DialogContent'
import DialogTitle from '@mui/material/DialogTitle'
import TextField from '@mui/material/TextField'
import { useId, useRef, useState } from 'react'

import { MessageNotice } from './Messages'

export function DownloadHandoff({
  title,
  url,
  onContinue,
  onClose,
}: {
  title: string
  url: string
  onContinue: () => void
  onClose: () => void
}) {
  const titleId = useId()
  const fieldRef = useRef<HTMLInputElement>(null)
  const [feedback, setFeedback] = useState<'copied' | 'manual' | null>(null)
  const entry = new URL(url, window.location.origin).href
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(entry)
      if (fieldRef.current?.value === entry) setFeedback('copied')
    } catch {
      if (fieldRef.current?.value !== entry) return
      fieldRef.current.focus()
      fieldRef.current.select()
      setFeedback('manual')
    }
  }
  return (
    <Dialog
      open
      fullWidth
      maxWidth="xs"
      aria-labelledby={titleId}
      onClose={onClose}
    >
      <DialogTitle id={titleId}>{title}</DialogTitle>
      <DialogContent>
        <p>如果当前应用打不开，请复制入口，在系统浏览器中粘贴并打开。</p>
        <TextField
          fullWidth
          label="下载入口"
          value={entry}
          inputRef={fieldRef}
          slotProps={{ input: { readOnly: true } }}
          onFocus={(event) => event.target.select()}
        />
        {feedback && (
          <MessageNotice
            kind={feedback === 'copied' ? 'success' : 'info'}
            text={
              feedback === 'copied'
                ? '已复制下载入口'
                : '入口已选中，请手动复制'
            }
          />
        )}
      </DialogContent>
      <DialogActions sx={{ flexWrap: 'wrap', rowGap: 1 }}>
        <Button variant="text" onClick={onClose}>
          关闭
        </Button>
        <Button variant="outlined" onClick={() => void copy()}>
          复制入口
        </Button>
        <Button onClick={onContinue}>在当前页继续</Button>
      </DialogActions>
    </Dialog>
  )
}
