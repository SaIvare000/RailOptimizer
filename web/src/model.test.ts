import assert from 'node:assert/strict'
import { test } from 'node:test'
import { rank, toInput, toMinutes, minutesBetween } from './model.ts'
import type { Itinerary } from './model.ts'

test('Beijing time round-trips across midnight', () => {
  const start = '2026-12-08T23:59'
  const end = '2026-12-09T00:01'
  assert.equal(toInput(toMinutes(start)), start)
  assert.equal(toMinutes(end) - toMinutes(start), 2)
  assert.equal(minutesBetween(`${start}+08:00`, `${end}+08:00`), 2)
})
test('price sorting retains unknown prices behind verified prices', () => {
  const item = (duration: number, price: number | null): Itinerary => ({
    objectives: [duration, price ?? 0, 0, 1, 0, 0, 0, 0, duration, 0],
    legs: [], status: price === null ? 'unknown' : 'verified', total_price_fen: price, score: 0,
  })
  const unknown = item(1, null), slow = item(100, 1000), fast = item(60, 2000)
  assert.deepEqual(rank([unknown, fast, slow], 'cheapest', Array(10).fill(0)), [slow, fast, unknown])
  assert.deepEqual(rank([fast, slow], 'fastest', Array(10).fill(0)), [fast, slow])
})
