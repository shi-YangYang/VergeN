import Button from '@mui/material/Button'
import Paper from '@mui/material/Paper'
import Table from '@mui/material/Table'
import TableBody from '@mui/material/TableBody'
import TableCell from '@mui/material/TableCell'
import TableHead from '@mui/material/TableHead'
import TableRow from '@mui/material/TableRow'
import { useRef, useState } from 'react'
import { useSearchParams } from 'react-router-dom'

import { downloadAdminPackage, type PackageFile } from '../../api'
import { needsDownloadHandoff } from '../../components/download-handoff-env'
import { DownloadHandoff } from '../../components/DownloadHandoff'
import { useMessage, alertContext } from '../../components/message-context'

import { PLATFORM_LABELS } from './platforms'

export function ReleaseFileLibrary({
  packages,
  busy,
  removePackage,
}: {
  packages: PackageFile[]
  busy: boolean
  removePackage: (item: PackageFile) => void
}) {
  const message = useMessage()
  const [params] = useSearchParams()
  const requestedName = params.get('file')
  const requestedFile = packages.find(({ name }) => name === requestedName)
  const [handoffName, setHandoffName] = useState<string | null>(null)
  const handoff = packages.find(({ name }) => name === handoffName)
  const [lastAttempt, setLastAttempt] = useState('')
  const requestingRef = useRef(false)
  const download = async (item: PackageFile) => {
    if (requestingRef.current) return
    requestingRef.current = true
    setLastAttempt(item.name)
    try {
      await downloadAdminPackage(item.name)
    } catch (err) {
      message.error(alertContext(err))
    } finally {
      requestingRef.current = false
    }
  }
  const chooseDownload = (item: PackageFile) => {
    if (needsDownloadHandoff()) setHandoffName(item.name)
    else void download(item)
  }

  return (
    <Paper
      component="section"
      variant="outlined"
      className="panel release-files"
    >
      <div className="release-section-heading">
        <h2>已上传文件</h2>
        <span className="muted">{packages.length} 个文件</span>
      </div>
      {requestedName !== null &&
        (requestedFile ? (
          <div className="row-form">
            <strong style={{ overflowWrap: 'anywhere' }}>
              {requestedFile.name}
            </strong>
            <Button onClick={() => chooseDownload(requestedFile)}>
              下载此文件
            </Button>
          </div>
        ) : (
          <p role="status">当前文件库中没有这个文件。</p>
        ))}
      <div className="package-table">
        <Table className="mobile-cards">
          <TableHead>
            <TableRow>
              <TableCell>文件名</TableCell>
              <TableCell>平台 / 用途</TableCell>
              <TableCell>大小</TableCell>
              <TableCell>操作</TableCell>
            </TableRow>
          </TableHead>
          <TableBody>
            {packages.map((item) => (
              <TableRow key={item.name} selected={item === requestedFile}>
                <TableCell data-label="文件名">
                  <Button
                    variant="outlined"
                    type="button"
                    onClick={() => chooseDownload(item)}
                  >
                    {item.name}
                  </Button>
                  {lastAttempt === item.name && (
                    <Button
                      variant="text"
                      onClick={() => setHandoffName(item.name)}
                    >
                      下载遇到问题？
                    </Button>
                  )}
                </TableCell>
                <TableCell data-label="平台 / 用途">
                  {PLATFORM_LABELS[item.platform]} ·{' '}
                  {item.kind === 'updater' ? '更新包' : '安装包'}
                </TableCell>
                <TableCell data-label="大小">{item.size}</TableCell>
                <TableCell data-label="操作" className="actions">
                  <div className="action-buttons">
                    <Button
                      variant="outlined"
                      color="error"
                      type="button"
                      disabled={busy}
                      onClick={() => removePackage(item)}
                    >
                      删除文件
                    </Button>
                  </div>
                </TableCell>
              </TableRow>
            ))}
            {!packages.length && (
              <TableRow>
                <TableCell colSpan={4} className="muted">
                  暂无文件。
                </TableCell>
              </TableRow>
            )}
          </TableBody>
        </Table>
      </div>
      {handoff && (
        <DownloadHandoff
          title="下载文件"
          url={`/admin/clients/files?file=${encodeURIComponent(handoff.name)}`}
          onContinue={() => void download(handoff)}
          onClose={() => setHandoffName(null)}
        />
      )}
    </Paper>
  )
}
