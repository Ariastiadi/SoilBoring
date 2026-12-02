import { useEffect, useMemo, useState } from 'react'
import { getActivity, type AuditEvent, type EntityDef } from '../api'
import { describeEvent, formatTime } from '../BoreholeDetail'
import { locale, t } from '../i18n'
import { useSchemas } from '../records'
import { PageHead, formatDate } from '../ui'

const ACCOUNT_LABELS: Record<string, string> = {
  'account.first_admin': 'First admin created',
  'account.password_changed': 'Password changed',
  'account.2fa_enabled': 'Two-step verification turned on',
  'account.2fa_disabled': 'Two-step verification turned off',
  'account.recovery_codes_created': 'Recovery codes created',
  'account.password_reset_with_code': 'Password reset with a recovery code',
  'account.reset_email_sent': 'Password reset email sent',
  'account.reset_email_failed': 'Password reset email failed',
  'account.password_reset_by_email': 'Password reset from email link',
  'user.created': 'User created',
  'user.deleted': 'User removed',
  'user.password_reset': 'Password reset by admin',
  'user.2fa_reset': 'Two-step verification turned off by admin',
  'account.requested': 'Account requested',
  'user.request_approved': 'Account request approved',
  'user.request_rejected': 'Account request rejected',
  'user.clients_linked': 'Client access changed',
}

/** What happened to a record, by the last part of the action ("projects.updated"). */
const RECORD_VERBS: Record<string, string> = {
  created: '{what} created',
  updated: '{what} edited',
  deleted: '{what} deleted',
  submit: '{what} submitted for review',
  review: '{what} reviewed',
  approve: '{what} approved',
  return: '{what} returned for correction',
  reopen: '{what} reopened',
  acknowledge: '{what} acknowledged by the office',
  process: '{what} being processed',
  done: '{what} finished',
  status: '{what}: status changed',
  standard: 'Standard tasks created',
  collection_note: 'Collection note added',
}

const ID_LIKE = /^[0-9a-f]{16}$/

function shortValue(v: unknown, type?: string): string {
  if (v == null || v === '') return '–'
  if (type === 'date') return formatDate(String(v))
  if (typeof v === 'boolean') return v ? t('Yes') : t('No')
  if (typeof v === 'number') return (type === 'money' ? 'Rp ' : '') + v.toLocaleString(locale())
  if (Array.isArray(v)) return v.join(', ')
  const text = String(v).replace(/\s+/g, ' ')
  return text.length > 60 ? text.slice(0, 57) + '…' : text
}

function describe(e: AuditEvent, schemas: Record<string, EntityDef> | null): string {
  if (ACCOUNT_LABELS[e.action]) return t(ACCOUNT_LABELS[e.action])
  const dot = e.action.lastIndexOf('.')
  const entity = schemas?.[e.action.slice(0, dot)]
  const verb = RECORD_VERBS[e.action.slice(dot + 1)]
  if (!entity || !verb) return describeEvent(e)
  const label = t(verb, { what: t(entity.label_one) })
  const changes = e.changes as Record<string, unknown> | undefined
  if (!changes) return label
  if (typeof changes.note === 'string' && changes.note) return `${label}: ${shortValue(changes.note)}`
  // A new record lists every filled field: the record itself shows them better.
  if (e.action.endsWith('.created')) return label
  const parts = Object.entries(changes).map(([name, v]) => {
    const f = entity.fields.find(x => x.name === name)
    const fieldName = f ? t(f.label) : name
    if (!Array.isArray(v) || v.length !== 2 || f?.type === 'ref' || v.some(x => typeof x === 'string' && ID_LIKE.test(x))) return fieldName
    const options = f?.options as [string, string][] | null | undefined
    const shown = (x: unknown) => {
      const o = options?.find(opt => opt[0] === x)
      return o ? t(o[1]) : shortValue(x, f?.type)
    }
    return `${fieldName}: ${shown(v[0])} → ${shown(v[1])}`
  })
  return parts.length ? `${label} (${parts.join('; ')})` : label
}

/** Admin view of every change: logs, depth data, photos and accounts. */
export default function Activity() {
  const schemas = useSchemas()
  const [events, setEvents] = useState<AuditEvent[] | null>(null)
  const [error, setError] = useState('')
  const [filter, setFilter] = useState('')

  const load = () => {
    setError('')
    getActivity(undefined, 1000).then(setEvents).catch(e => setError(e.message))
  }
  useEffect(load, [])

  const shown = useMemo(() => {
    const q = filter.trim().toLowerCase()
    if (!events) return []
    return q ? events.filter(e => [e.user, e.target, e.action, describe(e, schemas)].join(' ').toLowerCase().includes(q)) : events
  }, [events, filter, schemas])

  return (
    <div>
      <PageHead title={t('Activity log')} description={t('Who changed what, and when. The newest 5000 changes are kept.')}
        actions={<button type="button" onClick={load}>{t('Refresh')}</button>} />
      <div className="toolbar" style={{ marginTop: 0 }}>
        <input type="search" value={filter} onChange={e => setFilter(e.target.value)} placeholder={t('Filter by user, borehole or action')} aria-label={t('Filter by user, borehole or action')} />
      </div>
      {error && <p className="notice error">{error}</p>}
      {!events ? <p className="muted">{t('Loading…')}</p> : (
        <div className="table-wrap">
          <table className="data-table activity-table">
            <thead><tr><th>{t('Time')}</th><th>{t('User')}</th><th>{t('Borehole / account')}</th><th>{t('Change')}</th></tr></thead>
            <tbody>
              {shown.map((e, i) => (
                <tr key={i}>
                  <td className="nowrap muted">{formatTime(e.at)}</td>
                  <td className="act-user">{e.user}</td>
                  <td><strong>{e.target}</strong></td>
                  <td>{describe(e, schemas)}</td>
                </tr>
              ))}
              {!shown.length && <tr><td colSpan={4} className="muted">{t('Nothing found.')}</td></tr>}
            </tbody>
          </table>
        </div>
      )}
    </div>
  )
}
