export type Status = 'verified' | 'unknown' | 'expired' | 'unavailable'
export type Category = 'balanced' | 'fastest' | 'cheapest' | 'comfort'
export type Place = { id: string; name: string; city: string; kind: 'city' | 'station'; code?: string }
export type Stock = { kind: 'available' | 'at_least' | 'unavailable' | 'unknown'; count?: number }
export type Leg = {
  key: { trip_id: string; service_date: string; board_seq: number; alight_seq: number; seat_class: string }
  train_no: string; from: string; to: string; from_name: string; to_name: string; depart: string; arrive: string; price_fen: number | null
  people: number; status: Status; stock: Stock; observed_at: number | null; expires_at: number | null
  source: string | null; transfer_buffer: number | null; possible_seat_change: boolean
  cross_station: { min_duration: number; cost_fen: number; source: string } | null
}
export type Itinerary = {
  objectives: number[]; legs: Leg[]; status: Status; total_price_fen: number | null; score: number
}
export type SearchResult = {
  itineraries: Itinerary[]; pending: Itinerary[]
  termination: string
  coverage: {
    snapshot: string; source: string; simulated: boolean; as_of: number; verified_candidates: number
    pending_candidates: number; blocked_opportunities: number; approximate: boolean
    pareto_certified: boolean; weighted_certified: boolean
  }
  stats: { compute_ms: number; network_ms: number; labels_generated: number; labels_pruned: number; provider_requests: number; cache_hits: number; unavailable_edges: number }
}
export type SearchQuery = {
  from: string; to: string; depart_from: number; depart_to: number; arrive_from: number; arrive_to: number
  people: number; max_transfers?: number; max_segments?: number; min_transfer?: number
  max_price_fen?: number | null; allow_standing?: boolean; allow_cross_station?: boolean
  seat_classes?: string[]; train_kinds?: string[]; mode?: string
  preferences?: { weights: number[]; seat_rank: Record<string, number>; max_downgrade_minutes: number | null
    preferred_departure: number | null; seat_position: string | null }
}
export type Health = {
  provider: { live: boolean; state: string; requests_sent: number }
  snapshot: string; source: string; simulated: boolean; observed_at: number; demo_query: SearchQuery | null; suggested_query: SearchQuery | null
}
export const defaultWeights = [1, 1, .25, .1, .4, 1, .3, .1, .25, 0]
const scales = [60, 10000, 1, 1, 60, 60, 30, 1, 60, 60]
export const seats: Record<string, string> = {
  business: '商务座', first: '一等座', second: '二等座', sleeper: '卧铺', standing: '无座',
  special: '特等座', soft_sleeper: '软卧', hard_sleeper: '硬卧', soft_seat: '软座', hard_seat: '硬座',
}
export const statusText: Record<Status, string> = {
  verified: '快照可行', unknown: '待核实', expired: '报价过期', unavailable: '不可行',
}
export const terminationText: Record<string, string> = {
  complete: '搜索完成', timeout: '已达到搜索时限', cancelled: '查询已取消', fast_limit: '已达到极速模式标签上限',
  request_budget: '已达到报价查询预算', source_unavailable: '实时报价源未启用', snapshot_incomplete: '部分报价尚未核实',
}
export const minutesBetween = (from: string, to: string) => (Date.parse(to) - Date.parse(from)) / 60000
export const toMinutes = (local: string) => Date.parse(`${local}+08:00`) / 60000
export const toInput = (minute: number) => new Date((minute + 480) * 60000).toISOString().slice(0, 16)
export const timeOf = (iso: string) => iso.slice(11, 16)
export const dateOf = (iso: string) => iso.slice(5, 10)
export const quoteTime = (second: number) => toInput(second / 60).replace('T', ' ')
export const durationText = (minutes: number) => minutes >= 60
  ? `${Math.floor(minutes / 60)}小时${minutes % 60 ? `${minutes % 60}分` : ''}` : `${minutes}分钟`
export const currency = (fen: number | null) => fen === null ? '待核实'
  : new Intl.NumberFormat('zh-CN', { maximumFractionDigits: 2 }).format(fen / 100)
export const keyOf = (i: Itinerary) => JSON.stringify(i.legs.map(l => l.key))

export function rank(itineraries: Itinerary[], category: Category, weights: number[]): Itinerary[] {
  const effective = weights.some(w => w > 0) ? weights : defaultWeights
  const score = (itinerary: Itinerary) => itinerary.objectives.reduce((sum, v, i) => sum + v * effective[i] / scales[i], 0)
  const primary = (itinerary: Itinerary) => {
    switch (category) {
      case 'fastest': return itinerary.objectives[0]
      case 'cheapest': return itinerary.total_price_fen ?? Infinity
      case 'comfort': return itinerary.objectives[4]
      default: return score(itinerary)
    }
  }
  const compareObjectives = (a: Itinerary, b: Itinerary) => {
    const index = a.objectives.findIndex((value, i) => value !== b.objectives[i])
    return index < 0 ? 0 : a.objectives[index] - b.objectives[index]
  }
  return [...itineraries].sort((a, b) => primary(a) - primary(b) || score(a) - score(b)
    || compareObjectives(a, b) || keyOf(a).localeCompare(keyOf(b)))
}
