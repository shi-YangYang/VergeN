import CloudUploadOutlined from '@mui/icons-material/CloudUploadOutlined'
import Button from '@mui/material/Button'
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
  const [useStandardInput, setUseStandardInput] = useState(false)
  const message = useMessage()
  const description = platform + ' ' + label
  const take = (file: File) => {
    if (!isSelectableReleaseFile(file.name, accept, version, expectedName)) {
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
    </>
  )
}
