//! Backward timetable rounds. One round adds one boarded train. Station departure
//! lists are scanned to keep the best onward choices for every transfer threshold.
use railopt_core::{Minute, Query, score};
use railopt_data::gtfs::Window;
use std::{
    collections::{BTreeSet, HashMap},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Goal {
    #[default]
    Overall,
    Fastest,
    Cheapest,
    Comfort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Ride {
    pub trip: usize,
    pub board: usize,
    pub alight: usize,
}

const NONE: usize = usize::MAX;
const PER_ORDER: usize = 24;

#[derive(Clone, Copy)]
struct Event {
    trip: usize,
    seq: usize,
    dep: Minute,
}

#[derive(Clone, Copy)]
struct Choice {
    arrive: Minute,
    ride: Minute,
    alight: usize,
    onward: usize,
}

#[derive(Clone, Copy)]
enum Metric {
    Arrival,
    Riding,
}

impl Metric {
    fn key(self, choice: Choice) -> (Minute, Minute, usize, usize) {
        let (first, second) = match self {
            Self::Arrival => (choice.arrive, choice.ride),
            Self::Riding => (choice.ride, choice.arrive),
        };
        (first, second, choice.alight, choice.onward)
    }
}

struct Schedule<'a> {
    window: &'a Window,
    q: &'a Query,
    via: &'a [String],
    events: Vec<Event>,
    base: Vec<usize>,
    departures: HashMap<&'a str, Vec<usize>>,
    connections: Vec<usize>,
}

impl<'a> Schedule<'a> {
    fn new(window: &'a Window, q: &'a Query, via: &'a [String]) -> Self {
        let mut events = Vec::new();
        let mut base = Vec::new();
        let mut departures = HashMap::<&str, Vec<usize>>::new();
        for (trip, train) in window.trips.iter().enumerate() {
            base.push(events.len());
            for (seq, stop) in train.stops.iter().enumerate() {
                if window.boarding[trip][seq]
                    && seq + 1 < train.stops.len()
                    && stop.dep_abs >= q.depart_from
                    && stop.dep_abs < q.arrive_to
                {
                    departures
                        .entry(&stop.station_id)
                        .or_default()
                        .push(events.len());
                }
                events.push(Event {
                    trip,
                    seq,
                    dep: stop.dep_abs,
                });
            }
        }
        for ids in departures.values_mut() {
            ids.sort_unstable_by_key(|&i| (events[i].dep, i));
        }
        let connections = window
            .trips
            .iter()
            .flat_map(|trip| &trip.stops)
            .map(|stop| {
                if stop.arr_abs > q.arrive_to {
                    return NONE;
                }
                let Some(list) = departures.get(stop.station_id.as_str()) else {
                    return NONE;
                };
                let index =
                    list.partition_point(|&id| events[id].dep < stop.arr_abs + q.min_transfer);
                list.get(index).copied().unwrap_or(NONE)
            })
            .collect();
        Self {
            window,
            q,
            via,
            events,
            base,
            departures,
            connections,
        }
    }

    fn advance(&self, p: usize, station: &str) -> usize {
        p + usize::from(self.via.get(p).is_some_and(|code| code == station))
    }

    fn next_table(&self, prior: &[Option<Choice>], metric: Metric) -> Vec<[usize; 2]> {
        let states = self.via.len() + 1;
        let mut suffix = vec![[NONE; 2]; prior.len()];
        for station in self.departures.values() {
            let mut best = vec![[NONE; 2]; states];
            for &id in station.iter().rev() {
                for (p, slots) in best.iter_mut().enumerate() {
                    let key = |i: usize| {
                        prior[i * states + p]
                            .map(|choice| (metric.key(choice), self.events[i].dep, i))
                    };
                    if let Some(value) = key(id) {
                        if slots[0] == NONE || value < key(slots[0]).unwrap() {
                            if slots[0] != NONE
                                && self.events[id].trip != self.events[slots[0]].trip
                            {
                                slots[1] = slots[0];
                            }
                            slots[0] = id;
                        } else if self.events[id].trip != self.events[slots[0]].trip
                            && (slots[1] == NONE || value < key(slots[1]).unwrap())
                        {
                            slots[1] = id;
                        }
                    }
                    suffix[id * states + p] = *slots;
                }
            }
        }
        suffix
    }

    fn scan(&self, rounds: usize, metric: Metric, cancel: &AtomicBool) -> Vec<Vec<Ride>> {
        let states = self.via.len() + 1;
        let mut layers: Vec<Vec<Option<Choice>>> = Vec::with_capacity(rounds);
        let mut travel: Vec<Option<Choice>> = vec![None; states];
        let mut next = travel.clone();
        for round in 0..rounds {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let suffixes = layers.last().map(|prior| self.next_table(prior, metric));
            let mut layer = vec![None; self.events.len() * states];
            for (trip, train) in self.window.trips.iter().enumerate() {
                if trip % 128 == 0 && cancel.load(Ordering::Relaxed) {
                    return Vec::new();
                }
                if round == 0
                    && !train.stops.iter().any(|stop| {
                        stop.station_id == self.q.to
                            && (self.q.arrive_from..=self.q.arrive_to).contains(&stop.arr_abs)
                    })
                {
                    continue;
                }
                travel.fill(None);
                for (seq, stop) in train.stops.iter().enumerate().rev() {
                    let i = self.base[trip] + seq;
                    let transfer = suffixes.as_ref().and_then(|suffix| {
                        let id = self.connections[i];
                        (id != NONE).then(|| {
                            (
                                &suffix[id * states..(id + 1) * states],
                                layers.last().unwrap(),
                            )
                        })
                    });
                    for (p, slot) in next.iter_mut().enumerate() {
                        let after = self.advance(p, &stop.station_id);
                        let continuing = travel[after];
                        if self.window.boarding[trip][seq] && stop.dep_abs >= self.q.depart_from {
                            layer[i * states + p] = continuing.map(|choice| Choice {
                                ride: choice.ride - stop.dep_abs,
                                ..choice
                            });
                        }
                        let exit = if self.window.alighting[trip][seq]
                            && stop.arr_abs <= self.q.arrive_to
                        {
                            if let Some((options, prior)) = transfer {
                                let id = options[after]
                                    .into_iter()
                                    .find(|&id| id != NONE && self.events[id].trip != trip);
                                id.and_then(|id| {
                                    prior[id * states + after].map(|tail| Choice {
                                        arrive: tail.arrive,
                                        ride: stop.arr_abs + tail.ride,
                                        alight: seq,
                                        onward: id,
                                    })
                                })
                            } else if round == 0
                                && stop.station_id == self.q.to
                                && after == self.via.len()
                                && stop.arr_abs >= self.q.arrive_from
                            {
                                Some(Choice {
                                    arrive: stop.arr_abs,
                                    ride: stop.arr_abs,
                                    alight: seq,
                                    onward: NONE,
                                })
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        *slot = match (continuing, exit) {
                            (Some(a), Some(b)) => {
                                Some(if metric.key(a) <= metric.key(b) { a } else { b })
                            }
                            (a, b) => a.or(b),
                        };
                    }
                    std::mem::swap(&mut next, &mut travel);
                }
            }
            layers.push(layer);
        }
        let mut plans = Vec::new();
        if let Some(starts) = self.departures.get(self.q.from.as_str()) {
            for &start in starts {
                if self.events[start].dep > self.q.depart_to {
                    break;
                }
                for (round, layer) in layers.iter().enumerate() {
                    if layer[start * states].is_none() {
                        continue;
                    }
                    let mut plan = Vec::with_capacity(round + 1);
                    let mut id = start;
                    let mut p = 0;
                    for remaining in (0..=round).rev() {
                        let event = self.events[id];
                        let choice =
                            layers[remaining][id * states + p].expect("recorded continuation");
                        plan.push(Ride {
                            trip: event.trip,
                            board: event.seq,
                            alight: choice.alight,
                        });
                        for stop in &self.window.trips[event.trip].stops[event.seq..=choice.alight]
                        {
                            p = self.advance(p, &stop.station_id);
                        }
                        id = choice.onward;
                    }
                    plans.push(plan);
                }
            }
        }
        plans
    }
}

pub(crate) fn vector(window: &Window, q: &Query, plan: &[Ride], rank: i64) -> railopt_core::Vector {
    let start = window.trips[plan[0].trip].stops[plan[0].board].dep_abs;
    let last = plan.last().unwrap();
    let end = window.trips[last.trip].stops[last.alight].arr_abs;
    let mut v = [0; railopt_core::DIM];
    v[0] = end - start;
    v[3] = plan.len() as i64;
    v[8] = end - q.depart_from;
    v[9] = q
        .preferences
        .preferred_departure
        .map_or(0, |p| (start - p).abs());
    for (i, ride) in plan.iter().enumerate() {
        let trip = &window.trips[ride.trip];
        v[4] += (trip.stops[ride.alight].arr_abs - trip.stops[ride.board].dep_abs) * rank;
        if i > 0 {
            let prev = plan[i - 1];
            if prev.trip == ride.trip {
                v[7] += 1;
            } else {
                v[2] += 1;
                let buffer = trip.stops[ride.board].dep_abs
                    - window.trips[prev.trip].stops[prev.alight].arr_abs
                    - q.min_transfer;
                v[6] += (30 - buffer).max(0);
            }
        }
    }
    v
}

pub(crate) fn shortlist(
    window: &Window,
    q: &Query,
    via: &[String],
    goal: Goal,
    cancel: &AtomicBool,
) -> Vec<Vec<Ride>> {
    let schedule = Schedule::new(window, q, via);
    let rounds = (usize::from(q.max_transfers) + 1).min(usize::from(q.max_segments));
    let mut unique = BTreeSet::new();
    let mut plans: Vec<_> = schedule
        .scan(rounds, Metric::Arrival, cancel)
        .into_iter()
        .chain(schedule.scan(rounds, Metric::Riding, cancel))
        .filter(|p| unique.insert(p.clone()))
        .map(|p| {
            let v = vector(window, q, &p, 1);
            (p, v, score(&v, &q.preferences.weights))
        })
        .collect();
    let compare = |g, a: &(_, railopt_core::Vector, f64), b: &(_, railopt_core::Vector, f64)| {
        match g {
            Goal::Overall => a.2.total_cmp(&b.2),
            Goal::Fastest => (a.1[0], a.1[8]).cmp(&(b.1[0], b.1[8])),
            // With unknown prices, favor fewer booked segments for a second
            // verification order. Actual price ranking uses verified quotes only.
            Goal::Cheapest => (a.1[3], a.1[0]).cmp(&(b.1[3], b.1[0])),
            Goal::Comfort => (a.1[4], a.1[6], a.1[0]).cmp(&(b.1[4], b.1[6], b.1[0])),
        }
        .then_with(|| a.2.total_cmp(&b.2))
    };
    plans.sort_by(|a, b| compare(goal, a, b));
    let mut chosen = Vec::new();
    let mut seen = BTreeSet::new();
    let mut covered_rounds = BTreeSet::new();
    let mut add = |p: &Vec<Ride>| {
        if seen.insert(p.clone()) {
            chosen.push(p.clone());
        }
    };
    // Put the selected objective first and reserve one candidate from every
    // feasible ride count, even when faster routes cluster in one round.
    for (p, _, _) in &plans {
        if covered_rounds.insert(p.len()) {
            add(p);
        }
    }
    let mut orders = Vec::new();
    for order_goal in [goal, Goal::Fastest, Goal::Comfort, Goal::Cheapest] {
        let mut order: Vec<_> = plans.iter().collect();
        order.sort_by(|a, b| compare(order_goal, a, b));
        orders.push(order);
    }
    for i in 0..PER_ORDER / 2 {
        for order in &orders {
            if let Some((p, _, _)) = order.get(i) {
                add(p);
            }
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use railopt_core::{Stop, Trip};

    fn trips(rows: &[&[(&str, i64)]]) -> Window {
        let mut window = Window {
            trips: Vec::new(),
            boarding: Vec::new(),
            alighting: Vec::new(),
        };
        for (i, row) in rows.iter().enumerate() {
            let trip = Trip {
                trip_id: format!("T{i}"),
                service_date: chrono::NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
                train_no: format!("G{i}"),
                kind: "G".into(),
                seats: Vec::new(),
                cancelled: false,
                stops: row
                    .iter()
                    .enumerate()
                    .map(|(seq, (code, t))| Stop {
                        station_id: (*code).into(),
                        seq,
                        arr_abs: *t,
                        dep_abs: *t,
                    })
                    .collect(),
            };
            window.trips.push(trip);
            window.boarding.push(vec![true; row.len()]);
            window.alighting.push(vec![true; row.len()]);
        }
        window
    }

    #[test]
    fn finds_two_unprompted_transfers_faster_than_a_single_transfer() {
        let window = trips(&[
            &[("AAA", 10), ("BBB", 20)],
            &[("BBB", 35), ("CCC", 50)],
            &[("CCC", 65), ("DDD", 90)],
            &[("BBB", 40), ("DDD", 150)],
            &[("AAA", 10), ("DDD", 180)],
            &[("CCC", 64), ("DDD", 70)],
        ]);
        let mut q = Query {
            from: "AAA".into(),
            to: "DDD".into(),
            depart_from: 10,
            depart_to: 50,
            arrive_to: 200,
            max_transfers: 2,
            max_segments: 3,
            min_transfer: 15,
            ..Query::default()
        };
        let flag = AtomicBool::new(false);
        let plans = shortlist(&window, &q, &[], Goal::Fastest, &flag);
        assert_eq!(
            plans[0].iter().map(|r| r.trip).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_eq!(vector(&window, &q, &plans[0], 1)[0], 80);
        q.max_transfers = 1;
        assert_eq!(
            shortlist(&window, &q, &[], Goal::Fastest, &flag)[0].len(),
            2
        );
    }

    #[test]
    fn enforces_order_and_recognizes_waypoints_inside_one_train() {
        let window = trips(&[&[("AAA", 10), ("BBB", 20), ("CCC", 30), ("DDD", 40)]]);
        let q = Query {
            from: "AAA".into(),
            to: "DDD".into(),
            depart_from: 0,
            depart_to: 50,
            arrive_to: 100,
            max_transfers: 0,
            max_segments: 1,
            ..Query::default()
        };
        let flag = AtomicBool::new(false);
        assert_eq!(
            shortlist(
                &window,
                &q,
                &["BBB".into(), "CCC".into()],
                Goal::Fastest,
                &flag
            )[0]
            .len(),
            1
        );
        assert!(
            shortlist(
                &window,
                &q,
                &["CCC".into(), "BBB".into()],
                Goal::Fastest,
                &flag
            )
            .is_empty()
        );
    }
}
