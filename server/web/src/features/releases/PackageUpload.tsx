import CloudUploadOutlined from '@mui/icons-material/CloudUploadOutlined'
import Button from '@mui/material/Button'
import Dialog from '@mui/material/Dialog'
import DialogActions from '@mui/material/DialogActions'
import DialogContent from '@mui/material/DialogContent'
import DialogTitle from '@mui/material/DialogTitle'
import List from '@mui/material/List'
import ListItemButton from '@mui/material/ListItemButton'
import ListItemText from '@mui/material/ListItemText'
import Stack from '@mui/material/Stack'
import { useRef, useState } from 'react'

import { useMessage } from '../../components/message-context'

import { isSelectableReleaseFile, releasePickerOptions } from './release-files'

type OpenFilePicker = (
  options: ReturnType<typeof releasePickerOptions>,
) => Promise<{ getFile(): Promise<File> }[]>

function isCrossOriginFrame() {
  try {
    return window.top?.location.origin !== window.location.origin
  } catch {
    return true
  }
}

export function PackageUpload({
  label,
  platform,
  accept,
  version,
  expectedName,
  disabled,
  onFile,
}: {
  label: string
  platform: string
  accept: string
  version: string
  expectedName?: string
  disabled: boolean
  onFile: (file: File) => void
}) {
  const inputRef = useRef<HTMLInputElement>(null)
  const directoryRef = useRef<HTMLInputElement>(null)
  const [useStandardInput, setUseStandardInput] = useState(false)
  const [matches, setMatches] = useState<File[] | null>(null)
  const message = useMessage()
  const description = platform + ' ' + label
  const compatible = (name: string) =>
    isSelectableReleaseFile(name, accept, version, expectedName)
  const close = () => setMatches(null)
  const take = (file: File) => {
    if (!compatible(file.name)) {
      message.error(
        expectedName
          ? '请选择与更新文件配套的 ' + expectedName
          : '请选择 v' +
              version.trim().replace(/^v/, '') +
              ' 的 ' +
              accept +
              ' 文件',
      )
      return
    }
    close()
    onFile(file)
  }

  const chooseSingleFile = async () => {
    const host = window as Window & { showOpenFilePicker?: OpenFilePicker }
    if (
      useStandardInput ||
      !host.isSecureContext ||
      !host.showOpenFilePicker ||
      isCrossOriginFrame()
    ) {
      inputRef.current?.click()
      return
    }
    try {
      const [handle] = await host.showOpenFilePicker(
        releasePickerOptions(accept, description),
      )
      if (handle) take(await handle.getFile())
    } catch (err) {
      if (err instanceof Error && err.name === 'AbortError') return
      if (
        err instanceof Error &&
        (err.name === 'SecurityError' ||
          err.name === 'NotAllowedError' ||
          err.name === 'NotSupportedError')
      ) {
        setUseStandardInput(true)
        if (navigator.userActivation?.isActive) inputRef.current?.click()
        else message.info(`请再次点击“${label}”选择文件。`)
      } else {
        message.error('未能读取所选文件，请重新选择。')
      }
    }
  }

  return (
    <>
      <Stack sx={{ minWidth: 0, maxWidth: '100%', alignItems: 'flex-start' }}>
        <Button
          type="button"
          variant="outlined"
          className="package-upload"
          disabled={disabled}
          aria-label={description}
          startIcon={<CloudUploadOutlined />}
          onClick={() => void chooseSingleFile()}
        >
          {label}
        </Button>
        {typeof HTMLInputElement !== 'undefined' &&
          'webkitdirectory' in HTMLInputElement.prototype && (
            <Button
              type="button"
              size="small"
              variant="text"
              disabled={disabled}
              aria-label={description + '：筛选文件夹'}
              onClick={() => directoryRef.current?.click()}
            >
              筛选文件夹
            </Button>
          )}
      </Stack>
      <input
        ref={inputRef}
        type="file"
        hidden
        accept={accept}
        aria-label={description + '：选择单个文件'}
        onChange={(e) => {
          const f = e.currentTarget.files?.[0]
          e.currentTarget.value = ''
          if (f) take(f)
        }}
      />
      <input
        ref={directoryRef}
        type="file"
        hidden
        multiple
        {...{ webkitdirectory: '' }}
        aria-label={description + '：选择文件夹'}
        onChange={(e) => {
          const files = Array.from(e.currentTarget.files ?? [])
          e.currentTarget.value = ''
          setMatches(files.filter((f) => compatible(f.name)))
        }}
      />
      <Dialog
        open={matches !== null}
        onClose={close}
        fullWidth
        maxWidth="sm"
        aria-label={description}
      >
        <DialogTitle>{description}</DialogTitle>
        <DialogContent>
          {matches &&
            (matches.length ? (
              <List aria-label="匹配的文件">
                {matches.map((f) => (
                  <ListItemButton
                    key={f.webkitRelativePath}
                    onClick={() => take(f)}
                  >
                    <ListItemText
                      primary={f.name}
                      secondary={f.webkitRelativePath}
                    />
                  </ListItemButton>
                ))}
              </List>
            ) : (
              <p>此文件夹没有匹配的文件。</p>
            ))}
        </DialogContent>
        <DialogActions>
          <Button onClick={close}>取消</Button>
        </DialogActions>
      </Dialog>
    </>
  )
}
