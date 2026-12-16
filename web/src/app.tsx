import { useEffect, useId, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import {
  ArrowDownUp, ArrowRight, Armchair, CalendarDays, ChevronDown, CircleHelp, Clock3, FlaskConical,
  ListFilter, MapPin, Search, SlidersHorizontal, TrainFront, Users, Wallet, X, Zap,
} from 'lucide-react'
import {
  currency, dateOf, defaultWeights, durationText, keyOf, minutesBetween, quoteTime, rank, seats,
  statusText, terminationText, timeOf, toInput, toMinutes,
} from './model'
import type { Category, Health, Itinerary, Leg, Place, SearchQuery, SearchResult } from './model'

async function api<T>(path: string, body?: unknown, method?: string): Promise<T> {
  const response = await fetch(path, {
    method: method ?? (body ? 'POST' : 'GET'),
    ...(body ? { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) } : {}),
  })
  const data = await response.json()
  if (!response.ok) throw new Error(data.message ?? '查询暂不可用')
  return data
}

const exampleFrom: Place = { id: 'city:guangzhou', name: '广州', city: '广州', kind: 'city' }
const exampleTo: Place = { id: 'city:wuhan', name: '武汉', city: '武汉', kind: 'city' }
const categories: { id: Category; name: string; icon: typeof SlidersHorizontal }[] = [
  { id: 'balanced', name: '综合', icon: SlidersHorizontal },
  { id: 'fastest', name: '最快', icon: Zap },
  { id: 'cheapest', name: '最低价', icon: Wallet },
  { id: 'comfort', name: '舒适', icon: Armchair },
]
const weightFields = [
  '旅程时间', '总票价', '换车', '购票段数', '席别舒适度', '无座时间', '换乘余量', '潜在换座', '较早到达', '偏好出发时刻',
]
const ranksDefault = { business: 0, first: 1, second: 2, sleeper: 1, standing: 6 }
const seatOrder = Object.keys(ranksDefault)
const demoDate = '2026-12-08'
const defaultWindows = [`${demoDate}T08:00`, `${demoDate}T12:00`, `${demoDate}T08:00`, `${demoDate}T20:00`]
const windowLabels = ['最早出发', '最晚出发', '最早到达', '最晚到达']
const defaultPlace = (id: string, places: Place[]) => places.find(p => p.id === id) ?? null

function PlaceField({ label, value, places, onChange }: {
  label: string; value: Place | null; places: Place[]; onChange: (place: Place | null) => void
}) {
  const [draft, setDraft] = useState('')
  const [open, setOpen] = useState(false)
  const [remote, setRemote] = useState<Place[]>([])
  const id = useId()
  const text = value?.name ?? draft
  useEffect(() => {
    if (!open || !draft.trim()) return
    let active = true
    const timer = window.setTimeout(() => {
      api<Place[]>(`/v1/stations?q=${encodeURIComponent(draft)}`)
        .then(list => { if (active) setRemote(list) })
        .catch(() => { if (active) setRemote([]) })
    }, 120)
    return () => { active = false; window.clearTimeout(timer) }
  }, [draft, open])
  const matches = (draft.trim()
    ? [...new Map([...remote, ...places].filter(p => [p.name, p.city, p.code ?? ''].join(' ').toLowerCase().includes(draft.trim().toLowerCase())).map(p => [p.id, p])).values()]
    : places).slice(0, 10)
  const choose = (place: Place) => { onChange(place); setDraft(''); setOpen(false) }
  return <div className="place field" onBlur={event => {
    if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false)
  }}>
    <label htmlFor={id}>{label}</label>
    <div className="field-input"><MapPin size={17} /><input id={id} value={text} placeholder="输入城市或车站"
      autoComplete="off" aria-expanded={open} aria-controls={`${id}-list`} role="combobox"
      onFocus={() => setOpen(true)} onChange={e => { onChange(null); setDraft(e.target.value); setOpen(true) }}
      onKeyDown={e => {
        if (e.key === 'Escape') setOpen(false)
        if (e.key === 'Enter' && open && matches[0]) { e.preventDefault(); choose(matches[0]) }
      }} /></div>
    {open && <div className="place-results" id={`${id}-list`} role="listbox">
      {matches.length === 0 && <span className="place-empty">暂无匹配车站</span>}
      {matches.map(p => <button type="button" role="option" aria-label={p.code ? `${p.name} ${p.code} ${p.city}` : `${p.name} 同城所有车站`} aria-selected={p.id === value?.id} key={p.id} onClick={() => choose(p)}>
        <span>{p.name}{p.code && <small>{p.code}</small>}</span><small>{p.kind === 'city' ? '同城所有车站' : p.city}</small>
      </button>)}
    </div>}
  </div>
}

function LegDetails({ leg }: { leg: Leg }) {
  return <li className="leg">
    {(leg.transfer_buffer !== null || leg.possible_seat_change) && <div className="transfer">
      {leg.possible_seat_change ? '留在同一车次，分段购票可能换座'
        : `换乘余量 ${leg.transfer_buffer} 分钟${leg.cross_station ? ` · 跨站交通 ${leg.cross_station.min_duration} 分钟 · 每人 ¥${currency(leg.cross_station.cost_fen)} · ${leg.cross_station.source}` : ''}`}
    </div>}
    <div className="leg-title"><strong>{leg.train_no}</strong><span>{seats[leg.key.seat_class] ?? leg.key.seat_class} · {leg.people} 人</span>
      <span className={`status ${leg.status}`}>{statusText[leg.status]}</span><b>{leg.price_fen === null ? '价格待核实' : `¥${currency(leg.price_fen)}`}</b></div>
    <p>{dateOf(leg.depart)} {timeOf(leg.depart)} {leg.from_name} <ArrowRight size={13} /> {dateOf(leg.arrive)} {timeOf(leg.arrive)} {leg.to_name}</p>
    <small>运营日 {leg.key.service_date} · {leg.observed_at !== null ? `查询 ${quoteTime(leg.observed_at)}` : '无报价记录'}
      {leg.expires_at !== null && ` · 到期 ${quoteTime(leg.expires_at)}`}
      {leg.status === 'verified' && ['available', 'at_least'].includes(leg.stock.kind) && ` · 快照余量 ${leg.stock.kind === 'at_least' ? '至少 ' : ''}${leg.stock.count}`}
      {leg.source && ` · ${leg.source}`}</small>
  </li>
}

function JourneyCard({ item, featured }: { item: Itinerary; featured?: string }) {
  const [expanded, setExpanded] = useState(false)
  const detailsId = useId()
  const first = item.legs[0], last = item.legs[item.legs.length - 1]
  const dayChange = last.arrive.slice(0, 10) !== first.depart.slice(0, 10)
  const changes = item.objectives[2]
  const split = item.legs.some(l => l.possible_seat_change)
  const classes = [...new Set(item.legs.map(l => seats[l.key.seat_class] ?? l.key.seat_class))]
  return <article className={`journey ${featured ? 'featured' : ''}`}>
    <div className="journey-top">
      <div><span className="train-icon"><TrainFront size={16} /></span><strong>{[...new Set(item.legs.map(l => l.train_no))].join(' · ')}</strong>
      <span className="journey-type">{changes ? `${changes} 次换乘` : split ? '同车分段' : '直达'}</span></div>
      <span className={`status ${item.status}`}>{statusText[item.status]}</span>
    </div>
    <div className="journey-main">
      <div className="journey-end"><strong>{timeOf(first.depart)}</strong><span>{first.from_name}</span></div>
      <div className="travel-line"><span>{durationText(minutesBetween(first.depart, last.arrive))}</span><i /><small>{item.legs.length} 段 · {classes.join(' / ')}</small></div>
      <div className="journey-end"><strong>{timeOf(last.arrive)}{dayChange && <sup>{dateOf(last.arrive)}</sup>}</strong><span>{last.to_name}</span></div>
      <div className="price"><strong>{item.total_price_fen !== null && <sup>¥</sup>}{currency(item.total_price_fen)}</strong>
        <span>{item.total_price_fen !== null ? `${first.people} 人合计` : '总价未知'}</span></div>
    </div>
    <div className="journey-foot"><span>{featured ?? (split ? '同车连续区间，分别购票' : '北京时间')}</span>
      <button type="button" className="text-btn" aria-expanded={expanded} aria-controls={detailsId} onClick={() => setExpanded(p => !p)}>
        {expanded ? '收起明细' : '分段明细'} <ChevronDown size={15} className={expanded ? 'rotate' : ''} />
      </button>
    </div>
    {expanded && <ol id={detailsId} className="leg-list">{item.legs.map((leg, i) => <LegDetails key={i} leg={leg} />)}</ol>}
  </article>
}

export function App() {
  const [health, setHealth] = useState<Health | null>(null)
  const [places, setPlaces] = useState<Place[]>([exampleFrom, exampleTo])
  const [from, setFrom] = useState<Place | null>(exampleFrom)
  const [to, setTo] = useState<Place | null>(exampleTo)
  const [windows, setWindows] = useState(defaultWindows)
  const [people, setPeople] = useState('1')
  const [maxTransfers, setMaxTransfers] = useState('1')
  const [maxSegments, setMaxSegments] = useState('3')
  const [minTransfer, setMinTransfer] = useState('15')
  const [budget, setBudget] = useState('')
  const [allowedSeats, setAllowedSeats] = useState<string[]>([])
  const [trainKinds, setTrainKinds] = useState<string[]>([])
  const [standing, setStanding] = useState(false)
  const [crossStation, setCrossStation] = useState(false)
  const [mode, setMode] = useState('deep')
  const [ranks, setRanks] = useState<Record<string, number>>(ranksDefault)
  const [downgrade, setDowngrade] = useState('')
  const [position, setPosition] = useState('')
  const [preferredDepart, setPreferredDepart] = useState('')
  const [weights, setWeights] = useState(defaultWeights)
  const [advanced, setAdvanced] = useState(false)
  const [showPending, setShowPending] = useState(false)
  const [category, setCategory] = useState<Category>('balanced')
  const [result, setResult] = useState<SearchResult | null>(null)
  const [summary, setSummary] = useState('')
  const [dirty, setDirty] = useState(false)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [progress, setProgress] = useState('')
  const [job, setJob] = useState('')
  const active = useRef<EventSource | null>(null)
  const running = useRef(false)

  function submit(query: SearchQuery, label: string) {
    running.current = true
    setDirty(false); setError(''); setBusy(true); setProgress('正在准备搜索'); setJob('')
    void api<{job_id: string}>('/v1/jobs', query).then(({ job_id }) => {
      setJob(job_id)
      active.current?.close()
      const events = new EventSource(`/v1/jobs/${job_id}/events`)
      active.current = events
      const fail = (message: string) => { events.close(); running.current = false; setError(message); setBusy(false) }
      events.onmessage = event => {
        const update = JSON.parse(event.data)
        if (update.stage === 'done') {
          events.close()
          void api<{result: SearchResult}>(`/v1/jobs/${job_id}`).then(({ result }) => {
            setResult(result); setSummary(label); setShowPending(false)
            running.current = false; setBusy(false); setProgress('')
          }).catch(e => fail(e.message))
        } else if (update.stage === 'error') {
          fail(update.message)
        } else {
          setProgress(update.stage === 'verifying' ? `正在验证报价 · 已查询 ${update.requests} 次` : '正在计算可行路径')
        }
      }
      events.onerror = () => fail('查询进度连接已断开，请重新搜索。')
    }).catch(e => { running.current = false; setError(e.message); setBusy(false) })
  }

  useEffect(() => {
    let activeEffect = true
    void Promise.all([api<Health>('/health'), api<Place[]>('/v1/stations')]).then(([health, records]) => {
      if (!activeEffect) return
      setHealth(health); setPlaces(records)
      const initial = health.demo_query ?? health.suggested_query
      if (initial) {
        const demo = initial
        const origin = defaultPlace(demo.from, records)
        const target = defaultPlace(demo.to, records)
        setFrom(origin); setTo(target)
        setWindows([demo.depart_from, demo.depart_to, demo.arrive_from, demo.arrive_to].map(toInput))
        if (health.demo_query && origin && target) submit(demo, `${origin.name} → ${target.name}`)
      } else {
        setFrom(null); setTo(null)
        const today = quoteTime(health.observed_at).slice(0, 10)
        setWindows([`${today}T08:00`, `${today}T12:00`, `${today}T08:00`, `${today}T20:00`])
      }
    }).catch(e => setError(e.message))
    return () => { activeEffect = false; active.current?.close() }
  }, [])

  const changed = () => { if (result || running.current) setDirty(true) }
  const options = rank(result?.itineraries ?? [], category, weights)
  const featured = options[0]
  const preferred = categories.find(c => c.id === category)?.name
  function search(event: FormEvent) {
    event.preventDefault()
    if (!from || !to) { setError('请从联想列表选择出发地和目的地。'); return }
    const bounds = windows.map(toMinutes)
    if (bounds.some(n => !Number.isFinite(n))) { setError('请填写完整的北京时间范围。'); return }
    submit({
      from: from.id, to: to.id, depart_from: bounds[0], depart_to: bounds[1], arrive_from: bounds[2], arrive_to: bounds[3],
      people: Number(people), max_transfers: Number(maxTransfers), max_segments: Number(maxSegments),
      min_transfer: Number(minTransfer), max_price_fen: budget === '' ? null : Math.round(Number(budget) * 100),
      allow_standing: standing, allow_cross_station: crossStation, seat_classes: allowedSeats, train_kinds: trainKinds, mode,
      preferences: { weights, seat_rank: ranks, max_downgrade_minutes: downgrade === '' ? null : Number(downgrade),
        preferred_departure: preferredDepart ? toMinutes(preferredDepart) : null, seat_position: position || null },
    }, `${from.name} → ${to.name}`)
  }
  const toggle = (values: string[], item: string) => values.includes(item) ? values.filter(v => v !== item) : [...values, item]
  return <>
    <header className="topbar"><div className="shell topbar-inner">
      <div className="brand"><span className="brand-icon"><TrainFront size={22} strokeWidth={2.3}/></span><span>RailOptimizer</span><span className="brand-divider"/><small>铁路行程优化</small></div>
      {health?.simulated ? <span className="environment"><FlaskConical size={15}/> 离线模拟</span>
        : <span className="environment"><FlaskConical size={15}/> {health?.provider.live ? '12306 只读查询' : '时刻表快照'}</span>}
    </div></header>
    <main className="shell">
      <section className="intro">
        <h1>铁路行程规划</h1>
        <p>查找直达、中转和同车分段方案，按时间、价格或舒适度比较。</p>
      </section>
      <div className="dashboard">
        <aside>
          <form className="search-card" onSubmit={search}>
            <h2><Search size={19} /> 查询条件</h2>
            <div className="place-group">
              <PlaceField label="出发地" places={places} value={from} onChange={p => { setFrom(p); changed() }} />
              <button type="button" className="swap" title="交换起终点" aria-label="交换起终点" onClick={() => { setFrom(to); setTo(from); changed() }}><ArrowDownUp size={16} /></button>
              <PlaceField label="目的地" places={places} value={to} onChange={p => { setTo(p); changed() }} />
            </div>
            <div className="form-section">
              <div className="section-label"><CalendarDays size={16} /> 时间范围 <span>北京时间</span></div>
              <div className="window-grid">{windows.map((value, i) => <label className="field" key={i}>{windowLabels[i]}<input type="datetime-local" required value={value}
                onChange={e => { setWindows(values => values.map((v, j) => i === j ? e.target.value : v)); changed() }} /></label>)}</div>
            </div>
            <div className="form-section">
              <div className="section-label"><Users size={16} /> 人数与预算</div>
              <div className="pair-grid">
                <label className="field">同行人数<input type="number" min="1" max="99" required value={people} onChange={e => { setPeople(e.target.value); changed() }} /></label>
                <label className="field">总预算（元）<input type="number" min="0" max="100000000" step=".01" placeholder="不限" value={budget} onChange={e => { setBudget(e.target.value); changed() }} /></label>
              </div>
            </div>
            <div className="form-section">
              <button type="button" className="advanced-button" aria-expanded={advanced} onClick={() => setAdvanced(p => !p)}>
                <SlidersHorizontal size={17} /> 更多约束与偏好 <ChevronDown size={16} className={advanced ? 'rotate' : ''} />
              </button>
              {advanced && <div className="advanced-content">
                <div className="pair-grid">
                  <label className="field">最多换车<input type="number" value={maxTransfers} min="0" max="6" required onChange={e => { setMaxTransfers(e.target.value); changed() }} /></label>
                  <label className="field">最多购票段数<input type="number" value={maxSegments} min="1" max="12" required onChange={e => { setMaxSegments(e.target.value); changed() }} /></label>
                  <label className="field">最短换乘（分）<input type="number" value={minTransfer} min="0" max="1440" required onChange={e => { setMinTransfer(e.target.value); changed() }} /></label>
                  <label className="field">搜索模式<select value={mode} onChange={e => { setMode(e.target.value); changed() }}><option value="deep">深度</option><option value="fast">极速（近似）</option></select></label>
                </div>
                <fieldset><legend>允许车种 · 留空不限</legend><div className="checks">{['G', 'D', 'C', 'Z', 'T', 'K'].map(t => <label key={t}><input type="checkbox" checked={trainKinds.includes(t)} onChange={() => { setTrainKinds(toggle(trainKinds, t)); changed() }} />{t}</label>)}</div></fieldset>
                <fieldset><legend>允许席别 · 留空不限</legend><div className="checks">{seatOrder.map(t => <label key={t}><input type="checkbox" checked={allowedSeats.includes(t)} onChange={() => { setAllowedSeats(toggle(allowedSeats, t)); changed() }} />{seats[t]}</label>)}</div></fieldset>
                <div className="checks"><label><input type="checkbox" checked={standing} onChange={e => { setStanding(e.target.checked); changed() }} />允许无座</label>
                  <label><input type="checkbox" checked={crossStation} onChange={e => { setCrossStation(e.target.checked); changed() }} />允许同城跨站</label></div>
                <fieldset><legend>席别排序 · 数值越小越舒适</legend><div className="pair-grid">{seatOrder.map(t => <label className="field" key={t}>{seats[t]}
                  <input type="number" value={ranks[t]} min="0" max="1000" required onChange={e => { setRanks({ ...ranks, [t]: Number(e.target.value) }); changed() }} />
                </label>)}</div></fieldset>
                <label className="field">最多降级（分钟）<input type="number" min="0" max="10080" placeholder="不限" value={downgrade} onChange={e => { setDowngrade(e.target.value); changed() }} /></label>
                <label className="field">偏好出发时刻<input type="datetime-local" value={preferredDepart} onChange={e => { setPreferredDepart(e.target.value); changed() }} /></label>
                <label className="field">购票偏好（座位位置由出票决定）<select value={position} onChange={e => setPosition(e.target.value)}><option value="">不限</option><option value="window">靠窗</option><option value="aisle">靠过道</option></select></label>
              </div>}
            </div>
            <button className="primary" type="submit" disabled={busy || !health}><Search size={18} />{busy ? '正在搜索' : '搜索行程'}</button>
            {busy && <button type="button" className="cancel" disabled={!job} onClick={() => {
              setProgress('正在取消')
              void api(`/v1/jobs/${job}`, undefined, 'DELETE').catch(e => setError(e.message))
            }}><X size={15} /> 取消查询</button>}
          </form>
          <div className="notice"><CircleHelp size={17}/><p>{health?.simulated ? '当前使用冻结的模拟时刻表与库存。' : health?.provider.live ? '当前使用导入时刻表，按需向 12306 核验区间票价与库存。' : '当前使用导入的时刻表与库存快照。'} 购票请以铁路12306实际出票为准，分段票可能需要换座。</p></div>
        </aside>
        <section className="results" aria-label="行程方案">
          <div className="results-heading"><div><h2>行程方案</h2><p>{result ? summary : '选择出发地和目的地后搜索'}</p></div>
            {result && <span className="result-count">{options.length} 个可行方案</span>}</div>
          {error && <div role="alert" className="message error">{error}</div>}
          {busy && <div role="status" className="message"><Clock3 size={16} /> {progress}</div>}
          {dirty && <div className="message caution">条件已修改，重新搜索后可验证新条件。</div>}
          {result && <>
            <div className="toolbar">
              <div className="tabs" role="group" aria-label="方案排序">{categories.map(({ id, name, icon: Icon }) =>
                <button type="button" key={id} aria-pressed={category === id} onClick={() => setCategory(id)}>
                  <Icon size={16} />{name}
                </button>)}</div>
              <details className="weights"><summary><ListFilter size={17} /> 调整权重</summary>
                <div className="weights-panel">
                  <p>即时重排已缓存的可行方案</p>
                  {weightFields.map((label, i) => <label key={label}>{label}<input type="range" min="0" max="3" step=".05" value={weights[i]} onChange={e => {
                    setWeights(current => current.map((v, index) => i === index ? Number(e.target.value) : v))
                    setCategory('balanced')
                  }} /><output>{weights[i]}</output></label>)}
                  <button type="button" className="text-btn" onClick={() => setWeights(defaultWeights)}>恢复默认</button>
                </div>
              </details>
            </div>
            <div className="coverage"><span>{result.termination === 'source_unavailable' && health?.provider.live ? '12306 暂不可用' : terminationText[result.termination] ?? result.termination}</span>
              <span>{result.coverage.approximate ? '近似搜索' : result.coverage.pareto_certified ? '快照内 Pareto 已验证' : 'Pareto 覆盖未确认'}</span>
              <span>{quoteTime(result.coverage.as_of)}</span>
            </div>
            {options.length === 0 && <div className="empty"><TrainFront size={32} /><h3>当前快照没有已验证可行方案</h3><p>可查看待核实报价，或调整查询条件。</p></div>}
            <div className="cards">{options.map(item => <JourneyCard key={keyOf(item)} item={item}
              featured={item === featured ? `当前排序 · ${preferred}` : undefined} />)}</div>
            {result.pending.length > 0 && <>
              <button type="button" className="pending-button" aria-expanded={showPending} onClick={() => setShowPending(p => !p)}>
                {showPending ? '收起' : '查看'}待核实方案（{result.pending.length}） <ChevronDown size={16} className={showPending ? 'rotate' : ''}/>
              </button>
              {showPending && <div className="cards">{result.pending.slice(0, 30).map(item => <JourneyCard key={keyOf(item)} item={item} />)}
                {result.pending.length > 30 && <p>页面展示前 30 个待核实方案。完整结果可从查询 API 获取。</p>}
              </div>}
            </>}
            <details className="diagnostics"><summary>快照与搜索统计</summary><p>{result.coverage.snapshot} · {result.coverage.source} · 计算 {result.stats.compute_ms.toFixed(2)} ms · 检查到 {result.stats.unavailable_edges} 个不可用区间 · 请求 {result.stats.provider_requests} 次 · 缓存命中 {result.stats.cache_hits} 次</p></details>
          </>}
        </section>
      </div>
    </main>
    <footer className="shell footer"><TrainFront size={15} /> RailOptimizer <span>时区 UTC+08:00</span></footer>
  </>
}
