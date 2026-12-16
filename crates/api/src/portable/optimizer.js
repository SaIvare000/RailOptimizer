const el = id => document.getElementById(id)
const names = new Map()
const codes = new Map()
const seats = {
  business:'商务座', first:'一等座', second:'二等座', special:'特等座', sleeper:'卧铺',
  soft_sleeper:'软卧', hard_sleeper:'硬卧', soft_seat:'软座', hard_seat:'硬座', standing:'无座',
}
const termination = {
  timeout:'已达搜索时限', cancelled:'查询已取消', request_budget:'已达查询预算',
  source_unavailable:'部分数据源不可用', snapshot_incomplete:'搜索范围有限', fast_limit:'已达标签上限',
  complete:'搜索完成',
}
let outcome = null
let token = null
const chinaDay = offset => new Date(Date.now() + 8 * 3600000 + offset * 86400000).toISOString().slice(0, 10)
el('date').min = chinaDay(0)
el('date').max = chinaDay(14)
el('date').value = chinaDay(1)
codes.set('北京南','VNP'); codes.set('上海虹桥','AOH')
const code = value => codes.get(value.trim()) ?? value.trim().toUpperCase()
const label = value => names.get(value) ?? value
fetch('/v1/optimize/stations').then(res => res.json()).then(({stations}) => {
  for (const station of stations) {
    codes.set(station.name, station.code)
    names.set(station.code, station.name)
    const option = document.createElement('option')
    option.value = station.name
    option.label = station.code
    el('stations').append(option)
  }
}).catch(() => {
  codes.set('北京南','VNP'); codes.set('上海虹桥','AOH')
})

const money = value => value === null ? '票价待核实' : `¥${(value / 100).toLocaleString('zh-CN',{maximumFractionDigits:2})}`
const clock = second => new Date((second + 8 * 3600) * 1000).toISOString().slice(0,16).replace('T',' ')
const time = value => value.slice(5,16).replace('T',' ')
const element = (tag, content, className) => {
  const node = document.createElement(tag)
  node.textContent = content
  if (className) node.className = className
  return node
}
const message = (text, error = false) => {
  el('message').textContent = text
  el('message').className = error ? 'error' : ''
}
const viaInputs = () => [...el('via-list').querySelectorAll('input')]
function updateViaLabels() {
  const inputs = viaInputs()
  inputs.forEach((input, i) => {
    input.previousElementSibling.textContent = `必经站 ${i + 1}`
    input.closest('li').querySelector('button').setAttribute('aria-label', `移除必经站 ${i + 1}`)
  })
  el('add-via').disabled = inputs.length >= 4
}
el('add-via').addEventListener('click', () => {
  if (viaInputs().length >= 4) return
  const row = element('li', '', 'via-row')
  const name = document.createElement('label')
  const caption = document.createElement('span')
  const input = document.createElement('input')
  input.setAttribute('list', 'stations')
  input.placeholder = '输入站名或三字母电报码'
  input.maxLength = 30
  input.required = true
  name.append(caption, input)
  const remove = element('button', '移除', 'secondary')
  remove.type = 'button'
  remove.addEventListener('click', () => { row.remove(); updateViaLabels() })
  row.append(name, remove)
  el('via-list').append(row)
  updateViaLabels()
  input.focus()
})

function card(item) {
  const first = item.legs[0], last = item.legs.at(-1)
  const duration = item.objectives[0], transfers = item.objectives[2]
  const pending = item.status !== 'verified'
  const kind = transfers ? `${transfers} 次换车` : (item.legs.length > 1 ? '同车分段' : '直达')
  const distinct = new Set(item.legs.map(leg => leg.key.seat_class)).size
  const article = element('article','','trip')
  const head = element('div','','trip-head')
  head.append(element('strong',kind),element('b',`${time(first.depart)} → ${time(last.arrive)}`),
    element('span',`${duration} 分钟${distinct > 1 ? ' · 混合席别' : ''}`),
    element('b',money(item.total_price_fen),'fare-total'))
  article.append(head)
  const list = element('ul','','leg-list')
  for (const leg of item.legs) {
    const row = element('li',`${leg.train_no} · ${leg.from_name} ${time(leg.depart)} → ${leg.to_name} ${time(leg.arrive)}`)
    const stock = leg.status === 'expired' ? '报价已过期'
      : leg.stock.kind === 'available' ? `余 ${leg.stock.count} 张`
      : leg.stock.kind === 'at_least' ? `至少 ${leg.stock.count} 张` : '余量待核实'
    const gap = leg.transfer_buffer !== null ? ` · 额外换乘缓冲 ${leg.transfer_buffer} 分钟` : ''
    const seatChange = leg.possible_seat_change ? ' · 可能换座' : ''
    row.append(element('small',`${seats[leg.key.seat_class] ?? leg.key.seat_class} · ${leg.people} 人 · ${money(leg.price_fen)} · ${stock}${gap}${seatChange}`))
    list.append(row)
  }
  article.append(list)
  if (pending) article.append(element('small','余量、票价或预算需要核实','service-date'))
  return article
}

function render() {
  if (!outcome) return
  const {from_name:from, to_name:to, required, result, acquisition} = outcome
  const {coverage, stats} = result
  const simulated = coverage.simulated
  const candidates = [...result.itineraries]
  const scales = [60,10000,1,1,60,60,30,1,60,60]
  const weights = [Number(el('time-weight').value),Number(el('price-weight').value),.25,.1,.4,1,.3,.1,.25,0]
  const score = item => item.objectives.reduce((sum,v,i) => sum+v*weights[i]/scales[i],0)
  const type = el('sort').value
  const priority = item => type === 'duration' ? item.objectives[0] : type === 'price' ? item.total_price_fen
    : type === 'comfort' ? item.objectives[4] : score(item)
  candidates.sort((a,b) => priority(a)-priority(b) || score(a)-score(b))
  el('route').textContent = `${[from, ...required, to].join(' → ')} · ${candidates.length} 个已核实方案`
  el('as-of').textContent = simulated ? '示例快照 · 模拟库存与票价'
    : `${clock(coverage.as_of)} · ${termination[result.termination] ?? '搜索完成'} · 仅限已查询范围`
  const scopes = required.length ? [`必须按顺序停靠 ${required.join(' → ')}`] : []
  if (acquisition) {
    const via = acquisition.via.map(label).join('、')
    if (!required.length) scopes.push(via ? `候选中转站 ${via}` : '本次没有可用的自动中转候选。')
    for (const entry of acquisition.segments) {
      const extras = [entry.other_stations ? `过滤 ${entry.other_stations} 条其他站` : '',
        entry.invalid_rows ? `${entry.invalid_rows} 条异常记录` : ''].filter(Boolean)
      scopes.push(`${entry.date} ${label(entry.from)} → ${label(entry.to)} · ${entry.rows} 班${extras.length ? ' · '+extras.join(' · ') : ''}`)
    }
    scopes.push(...acquisition.failures)
    if (acquisition.conflicting_trips) scopes.push(`${acquisition.conflicting_trips} 个车次的站序无法合并，保留单独可核实区间。`)
    scopes.push(`向数据源发出 ${acquisition.http_requests} 次 HTTPS 请求 · 采集 ${Math.round(acquisition.network_ms)} 毫秒`)
  }
  scopes.push(`生成标签 ${stats.labels_generated} · 剪枝 ${stats.labels_pruned} · 求解 ${stats.compute_ms.toFixed(1)} 毫秒`)
  el('scopes').replaceChildren(...scopes.map(s => element('li',s)))
  el('trips').replaceChildren(...candidates.map(card))
  el('pending').hidden = result.pending.length === 0
  el('pending-title').textContent = `待核实方案 (${result.pending.length})`
  el('pending-trips').replaceChildren(...result.pending.slice(0,30).map(card))
  el('results').hidden = false
  if (!candidates.length) message(result.pending.length ? '已查询范围内没有完整核实的方案，仍有待核实候选。' : (required.length ? '已查询范围内未找到满足全部必经站及其他限制的方案。' : '已查询范围内未找到符合限制的方案。'))
}

async function run(demo) {
  if (token || (!demo && !el('optimizer').reportValidity())) return
  const from = code(el('from').value), to = code(el('to').value)
  const via = demo ? [] : viaInputs().map(input => code(input.value))
  const route = [from, ...via, to]
  if (!demo && (route.some(s => !/^[A-Z]{3}$/.test(s)) || new Set(route).size !== route.length)) {
    message('起点、终点和各必经站须互不相同。可输入常用站名或三字母电报码。',true)
    return
  }
  token = crypto.randomUUID()
  const selectedSeat = el('seat').value
  const body = {
    token, date:el('date').value, from, to, via, demo,
    people:Number(el('people').value), max_transfers:Number(el('transfers').value),
    max_segments:Number(el('segments').value), min_transfer:Number(el('min-transfer').value),
    max_price_fen:el('budget').value ? Math.round(Number(el('budget').value)*100) : null,
    depart_from:el('depart-from').value, depart_to:el('depart-to').value,
    arrive_to:el('arrive-to').value || null, arrive_next_day:el('arrive-day').value === 'next',
    seat_classes:selectedSeat ? [selectedSeat] : [], allow_standing:el('standing').checked,
  }
  el('submit').disabled = true
  el('demo').disabled = true
  el('cancel').hidden = false
  el('results').hidden = true
  outcome = null
  message(demo ? '正在用示例快照计算…' : '正在查询候选区间并优化…')
  try {
    const res = await fetch('/v1/optimize',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)})
    const payload = await res.json()
    if (!res.ok) throw new Error(payload.message ?? '查询失败。')
    outcome = payload
    message('')
    render()
  } catch(error) {
    message(error.message || '本地优化服务暂不可用。',true)
  } finally {
    token = null
    el('submit').disabled = false
    el('demo').disabled = false
    el('cancel').hidden = true
  }
}
el('optimizer').addEventListener('submit',event => { event.preventDefault(); run(false) })
el('demo').addEventListener('click',() => run(true))
el('cancel').addEventListener('click', async () => {
  if (!token) return
  try {
    await fetch('/v1/optimize/cancel',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({token})})
    if (token) message('正在取消查询…')
  } catch {
    message('暂时无法发送取消请求。',true)
  }
})
el('swap').addEventListener('click', () => {
  const from = el('from'), to = el('to')
  ;[from.value,to.value] = [to.value,from.value]
  const inputs = viaInputs()
  const reversed = inputs.map(input => input.value).reverse()
  inputs.forEach((input, index) => { input.value = reversed[index] })
})
el('sort').addEventListener('change',render)
for (const id of ['time-weight','price-weight']) el(id).addEventListener('input',() => {el('sort').value = 'balanced'; render()})
