const byId = id => document.getElementById(id)
const stations = new Map([
  ['北京南', 'VNP'], ['上海虹桥', 'AOH'], ['广州南', 'IZQ'],
  ['深圳北', 'IOQ'], ['武汉', 'WHN'], ['长沙南', 'CWQ'],
])
const names = {
  business: '商务座', first: '一等座', second: '二等座', special: '特等座',
  soft_sleeper: '软卧', hard_sleeper: '硬卧', soft_seat: '软座', hard_seat: '硬座', standing: '无座',
}
let snapshot = null
let routeStations = []
for (const [name, code] of stations) {
  const option = document.createElement('option')
  option.value = name
  option.label = code
  byId('stations').append(option)
}
const chinaDay = offset => new Date(Date.now() + 8 * 3600000 + offset * 86400000).toISOString().slice(0, 10)
byId('date').min = chinaDay(0)
byId('date').max = chinaDay(14)
byId('date').value = chinaDay(1)
byId('swap').addEventListener('click', () => {
  const from = byId('from')
  const to = byId('to')
  ;[from.value, to.value] = [to.value, from.value]
})
byId('sort').addEventListener('change', render)
const clock = minute => new Date((minute + 480) * 60000).toISOString().slice(0, 16).replace('T', ' ')
const smallTime = minute => clock(minute).slice(11)
const getCode = value => stations.get(value.trim()) ?? value.trim().toUpperCase()
const price = fen => fen === null ? '票价待核实' : `¥${(fen / 100).toLocaleString('zh-CN', { maximumFractionDigits: 2 })}`
const available = o => ['available', 'at_least'].includes(o.stock.kind) && o.stock.count > 0
const message = (text, kind = '') => {
  byId('message').textContent = text
  byId('message').className = kind
}

function node(tag, text, className = '') {
  const element = document.createElement(tag)
  element.textContent = text
  if (className) element.className = className
  return element
}

function render() {
  if (!snapshot) return
  const quotes = new Map()
  for (const quote of snapshot.offers) {
    const key = `${quote.key.trip_id}/${quote.key.service_date}`
    if (!quotes.has(key)) quotes.set(key, [])
    quotes.get(key).push(quote)
  }
  const results = snapshot.trips.map(trip => {
    const depart = trip.stops[0].dep_abs
    const arrive = trip.stops.at(-1).arr_abs
    const offers = quotes.get(`${trip.trip_id}/${trip.service_date}`) ?? []
    const lowest = Math.min(Infinity, ...offers.filter(o => available(o) && o.price_fen !== null).map(o => o.price_fen))
    return { trip, depart, arrive, offers, lowest }
  })
  const sort = byId('sort').value
  results.sort((a, b) => (sort === 'duration' ? (a.arrive - a.depart) - (b.arrive - b.depart)
    : sort === 'price' ? a.lowest - b.lowest : 0) || a.depart - b.depart || a.trip.train_no.localeCompare(b.trip.train_no))
  const stationNames = snapshot.stations.map((s, i) => s.name === s.code ? routeStations[i] : s.name)
  byId('route').textContent = `${stationNames.join(' → ')} · ${results.length} 班`
  byId('as-of').textContent = `查询于 ${clock(snapshot.observed_at / 60)}（北京时间）`
  byId('trips').replaceChildren(...results.map(({ trip, depart, arrive, offers }) => {
    const article = node('article', '', 'trip')
    const line = node('div', '', 'trip-head')
    const range = `${smallTime(depart)} → ${smallTime(arrive)}${clock(depart).slice(0, 10) !== clock(arrive).slice(0, 10) ? '（跨日）' : ''}`
    line.append(node('strong', trip.train_no), node('b', range),
      node('span', `用时 ${Math.floor((arrive - depart) / 60)} 时 ${(arrive - depart) % 60} 分`))
    article.append(line)
    const quotesList = node('ul', '', 'offers')
    for (const { key, stock, price_fen } of offers) {
      const notice = stock.kind === 'available' ? `余 ${stock.count} 张`
        : stock.kind === 'at_least' ? `至少有 ${stock.count} 张`
        : stock.kind === 'unavailable' ? '无可售票' : '库存待核实'
      const item = node('li', '', 'offer')
      item.append(node('span', names[key.seat_class] ?? key.seat_class), node('b', price(price_fen)),
        node('small', notice, ['available', 'at_least'].includes(stock.kind) ? 'available' : ''))
      quotesList.append(item)
    }
    article.append(quotesList)
    if (trip.service_date !== clock(depart).slice(0, 10)) {
      article.append(node('small', `列车运营日 ${trip.service_date}`, 'service-date'))
    }
    return article
  }))
  byId('results').hidden = false
  const notes = []
  if (!results.length) notes.push('未返回符合所选站点的可展示直达车次。')
  if (snapshot.diagnostics?.other_stations) {
    notes.push(`已过滤 ${snapshot.diagnostics.other_stations} 条其他车站的车次。`)
  }
  if (snapshot.diagnostics?.invalid_rows) {
    notes.push(`${snapshot.diagnostics.invalid_rows} 条记录字段不完整或冲突，暂无法核实。`)
  }
  message(notes.join(' '))
}

byId('search').addEventListener('submit', async event => {
  event.preventDefault()
  const from = getCode(byId('from').value)
  const to = getCode(byId('to').value)
  if (!/^[A-Z]{3}$/.test(from) || !/^[A-Z]{3}$/.test(to) || from === to) {
    message('请选择两个不同的常用车站，或输入各自的三字母车站代码。', 'error')
    return
  }
  routeStations = [byId('from').value, byId('to').value]
  byId('submit').disabled = true
  byId('results').hidden = true
  snapshot = null
  message('正在向 12306 查询余票…')
  try {
    const res = await fetch('/v1/12306/direct', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ date: byId('date').value, from, to }),
    })
    const payload = await res.json()
    if (!res.ok) throw new Error(payload.message ?? '查询失败。')
    snapshot = payload
    message('')
    render()
  } catch (error) {
    message(error.message || '本地查询服务暂不可用。', 'error')
  } finally {
    byId('submit').disabled = false
  }
})
