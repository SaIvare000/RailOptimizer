use crate::*;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Oracle,
    LabelSetting,
    Rounds,
    Dijkstra,
}

#[derive(Debug)]
struct Edge {
    key: OfferKey,
    trip: usize,
    seat: usize,
    from: usize,
    to: usize,
    dep: Minute,
    arr: Minute,
}

#[derive(Debug)]
pub struct Index {
    pub snapshot: Snapshot,
    edges: Vec<Edge>,
    station_index: HashMap<String, usize>,
    departures: Vec<Vec<usize>>,
    patterns: Vec<Vec<usize>>,
    patterns_at: Vec<Vec<usize>>,
    continuations: HashMap<(usize, usize), Vec<usize>>,
    transfers: Vec<Vec<(usize, usize)>>,
    reverse: Vec<Vec<(usize, i64)>>,
    offers: HashMap<OfferKey, usize>,
}

impl Index {
    pub fn new(snapshot: Snapshot) -> Result<Self, String> {
        Self::build(snapshot, false)
    }

    /// An acquired OD graph has timetable evidence only for its observed quotes.
    pub fn new_observed(snapshot: Snapshot) -> Result<Self, String> {
        Self::build(snapshot, true)
    }

    fn build(snapshot: Snapshot, observed_only: bool) -> Result<Self, String> {
        let observed = observed_only.then(|| {
            snapshot
                .offers
                .iter()
                .map(|offer| &offer.key)
                .collect::<HashSet<_>>()
        });
        let mut station_index = HashMap::new();
        for (i, station) in snapshot.stations.iter().enumerate() {
            if station.id.is_empty()
                || station.city_id.is_empty()
                || station_index.insert(station.id.clone(), i).is_some()
            {
                return Err("车站标识缺失或重复".into());
            }
        }
        if snapshot.version.is_empty() || snapshot.source.is_empty() || station_index.is_empty() {
            return Err("快照必须填写版本、来源和车站".into());
        }
        let mut edges = Vec::new();
        let mut patterns = BTreeMap::<Vec<usize>, Vec<usize>>::new();
        let mut trip_keys = HashSet::new();
        let mut keys = HashSet::new();
        let mut departures = vec![Vec::new(); station_index.len()];
        let mut continuations: HashMap<_, Vec<_>> = HashMap::new();
        let mut reverse: Vec<Vec<_>> = vec![Vec::new(); station_index.len()];
        for (trip_idx, trip) in snapshot.trips.iter().enumerate() {
            if trip.trip_id.is_empty()
                || !trip_keys.insert((&trip.trip_id, trip.service_date))
                || trip.stops.len() < 2
                || trip.seats.is_empty()
                || trip.seats.iter().collect::<HashSet<_>>().len() != trip.seats.len()
                || trip.seats.iter().any(String::is_empty)
            {
                return Err("车次、运营日、停站或席别无效".into());
            }
            for (i, stop) in trip.stops.iter().enumerate() {
                if !station_index.contains_key(&stop.station_id)
                    || stop.seq != i
                    || !(0..=75_000_000).contains(&stop.arr_abs)
                    || !(0..=75_000_000).contains(&stop.dep_abs)
                    || stop.arr_abs > stop.dep_abs
                    || (i > 0 && trip.stops[i - 1].dep_abs >= stop.arr_abs)
                {
                    return Err("站序或绝对时间无效，乘车区间必须严格向前".into());
                }
            }
            if !trip.cancelled {
                let pattern = trip
                    .stops
                    .iter()
                    .map(|stop| station_index[&stop.station_id])
                    .collect();
                patterns.entry(pattern).or_default().push(trip_idx);
            }
            for (i, board) in trip.stops.iter().enumerate() {
                for alight in &trip.stops[i + 1..] {
                    let from = station_index[&board.station_id];
                    let to = station_index[&alight.station_id];
                    if !trip.cancelled {
                        reverse[to].push((from, alight.arr_abs - board.dep_abs));
                    }
                    for (seat_index, seat) in trip.seats.iter().enumerate() {
                        let key = OfferKey {
                            trip_id: trip.trip_id.clone(),
                            service_date: trip.service_date,
                            board_seq: board.seq,
                            alight_seq: alight.seq,
                            seat_class: seat.clone(),
                        };
                        keys.insert(key.clone());
                        if trip.cancelled
                            || observed.as_ref().is_some_and(|known| !known.contains(&key))
                        {
                            continue;
                        }
                        let edge = edges.len();
                        departures[from].push(edge);
                        continuations.entry((trip_idx, i)).or_default().push(edge);
                        edges.push(Edge {
                            key,
                            trip: trip_idx,
                            seat: seat_index,
                            from,
                            to,
                            dep: board.dep_abs,
                            arr: alight.arr_abs,
                        });
                    }
                }
            }
        }
        for bucket in &mut departures {
            bucket.sort_unstable_by_key(|&i| (edges[i].dep, i));
        }
        let mut transfers = vec![Vec::new(); station_index.len()];
        let mut transfer_keys = HashSet::new();
        for (idx, transfer) in snapshot.transfers.iter().enumerate() {
            let (Some(&from), Some(&to)) = (
                station_index.get(&transfer.from),
                station_index.get(&transfer.to),
            ) else {
                return Err("换乘车站不存在".into());
            };
            if snapshot.stations[from].city_id != snapshot.stations[to].city_id
                || from == to
                || !(1..=1440).contains(&transfer.min_duration)
                || !(0..=10_000_000).contains(&transfer.cost_fen)
                || transfer.source.is_empty()
                || !transfer_keys.insert((from, to))
            {
                return Err("跨站换乘必须是同城、有时长、费用和来源的唯一有向记录".into());
            }
            transfers[from].push((to, idx));
            reverse[to].push((from, transfer.min_duration));
        }
        let mut offers = HashMap::new();
        for (idx, offer) in snapshot.offers.iter().enumerate() {
            if !keys.contains(&offer.key)
                || !valid_offer(offer)
                || offers.insert(offer.key.clone(), idx).is_some()
            {
                return Err("报价区间、时间、费用或唯一键无效".into());
            }
        }
        let mut patterns_at = vec![Vec::new(); station_index.len()];
        let mut route_trips = Vec::new();
        for (stations, trips) in patterns {
            let pattern = route_trips.len();
            route_trips.push(trips);
            for station in stations.into_iter().collect::<HashSet<_>>() {
                patterns_at[station].push(pattern);
            }
        }
        Ok(Self {
            snapshot,
            edges,
            station_index,
            departures,
            patterns: route_trips,
            patterns_at,
            continuations,
            transfers,
            reverse,
            offers,
        })
    }

    pub fn places(&self, place: &str) -> Vec<usize> {
        if let Some(id) = place.strip_prefix("city:") {
            return self
                .snapshot
                .stations
                .iter()
                .enumerate()
                .filter_map(|(i, s)| (s.city_id == id).then_some(i))
                .collect();
        }
        self.station_index.get(place).copied().into_iter().collect()
    }

    fn bounds(&self, destinations: &HashSet<usize>) -> Vec<i64> {
        let mut distances = vec![i64::MAX; self.departures.len()];
        let mut queue = BinaryHeap::new();
        for &to in destinations {
            distances[to] = 0;
            queue.push(Reverse((0, to)));
        }
        while let Some(Reverse((distance, to))) = queue.pop() {
            if distances[to] != distance {
                continue;
            }
            for &(from, duration) in &self.reverse[to] {
                if distance + duration < distances[from] {
                    distances[from] = distance + duration;
                    queue.push(Reverse((distance + duration, from)));
                }
            }
        }
        distances
    }

    fn offer<'a>(
        &'a self,
        key: &OfferKey,
        overlay: &'a BTreeMap<OfferKey, Offer>,
    ) -> Option<&'a Offer> {
        overlay
            .get(key)
            .or_else(|| self.offers.get(key).map(|&i| &self.snapshot.offers[i]))
    }
}

pub fn valid_offer(offer: &Offer) -> bool {
    offer.observed_at >= 0
        && offer.expires_at > offer.observed_at
        && offer
            .price_fen
            .is_none_or(|p| (0..=10_000_000).contains(&p))
        && !offer.source.is_empty()
}

fn availability(offer: Option<&Offer>, people: u32, as_of: i64) -> (Status, Option<i64>) {
    let Some(offer) = offer else {
        return (Status::Unknown, None);
    };
    if offer.observed_at > as_of {
        return (Status::Unknown, None);
    }
    if as_of >= offer.expires_at {
        return (Status::Expired, None);
    }
    let status = match offer.stock {
        Stock::Available(count) if count < people => Status::Unavailable,
        Stock::Unavailable => Status::Unavailable,
        Stock::Available(_) if offer.price_fen.is_some() => Status::Verified,
        Stock::AtLeast(count) if count >= people && offer.price_fen.is_some() => Status::Verified,
        _ => Status::Unknown,
    };
    (status, offer.price_fen)
}

#[derive(Clone, Copy, Debug)]
struct Step {
    edge: usize,
    transfer: Option<usize>,
    buffer: Option<i64>,
    same_train: bool,
}

#[derive(Clone, Debug)]
struct Label {
    last: Step,
    previous: Option<usize>,
    first_departure: Minute,
    objectives: Vector,
    downgraded: i64,
    via_done: usize,
    status: Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct State {
    trip: usize,
    alight: usize,
    seat: usize,
    first_departure: Minute,
    transfers: i64,
    segments: i64,
    via_done: usize,
}

impl Label {
    fn state(&self, edge: &Edge) -> State {
        State {
            trip: edge.trip,
            alight: edge.key.alight_seq,
            seat: edge.seat,
            first_departure: self.first_departure,
            transfers: self.objectives[2],
            segments: self.objectives[3],
            via_done: self.via_done,
        }
    }
}

fn weakly_dominates(a: &Vector, b: &Vector) -> bool {
    a.iter().zip(b).all(|(a, b)| a <= b)
}

pub fn rerank(itineraries: &mut [Itinerary], weights: &Weights) {
    for itinerary in itineraries.iter_mut() {
        itinerary.score = score(&itinerary.objectives, weights);
    }
    itineraries.sort_by(|a, b| {
        a.score
            .total_cmp(&b.score)
            .then_with(|| a.objectives.cmp(&b.objectives))
            .then_with(|| {
                a.legs
                    .iter()
                    .map(|leg| &leg.key)
                    .cmp(b.legs.iter().map(|leg| &leg.key))
            })
    });
}

pub struct Run<'a> {
    pub engine: Engine,
    pub as_of: i64,
    pub deadline: Instant,
    pub cancel: &'a AtomicBool,
    pub overlay: &'a BTreeMap<OfferKey, Offer>,
}

struct Search<'a> {
    idx: &'a Index,
    q: &'a Query,
    run: Run<'a>,
    targets: HashSet<usize>,
    via: Vec<usize>,
    wanted_rank: i64,
    lower_bounds: Vec<i64>,
    labels: Vec<Label>,
    bags: HashMap<State, Vec<usize>>,
    retired: HashSet<usize>,
    verified: Vec<usize>,
    pending: Vec<usize>,
    unavailable: HashSet<usize>,
    stats: Stats,
    termination: Termination,
}

impl Search<'_> {
    fn interrupted(&mut self) -> bool {
        if self.run.cancel.load(Ordering::Relaxed) {
            self.termination = Termination::Cancelled;
        } else if Instant::now() >= self.run.deadline {
            self.termination = Termination::Timeout;
        } else if self.q.mode == Mode::Fast && self.stats.labels_generated >= 6000 {
            self.termination = Termination::FastLimit;
        }
        self.termination != Termination::Complete
    }

    fn rank(&self, seat: &str) -> i64 {
        self.q.preferences.seat_rank.get(seat).copied().unwrap_or(3)
    }

    fn extend(
        &mut self,
        id: Option<usize>,
        edge_id: usize,
        transfer_id: Option<usize>,
    ) -> Option<Label> {
        let edge = &self.idx.edges[edge_id];
        let trip = &self.idx.snapshot.trips[edge.trip];
        let seat = &edge.key.seat_class;
        let q = self.q;
        if (!q.train_kinds.is_empty() && !q.train_kinds.contains(&trip.kind))
            || (!q.seat_classes.is_empty() && !q.seat_classes.contains(seat))
            || (!q.allow_standing && seat == "standing")
            || edge.arr > q.arrive_to
            || (self.run.engine == Engine::Rounds
                && edge.arr.saturating_add(self.lower_bounds[edge.to]) > q.arrive_to)
        {
            return None;
        }
        let mut step = Step {
            edge: edge_id,
            transfer: transfer_id,
            buffer: None,
            same_train: false,
        };
        let mut vector = [0; DIM];
        let mut status = Status::Verified;
        let mut first = edge.dep;
        let mut downgraded = 0;
        if let Some(id) = id {
            let previous = &self.labels[id];
            let last = &self.idx.edges[previous.last.edge];
            vector = previous.objectives;
            status = previous.status;
            first = previous.first_departure;
            downgraded = previous.downgraded;
            step.same_train = edge.trip == last.trip;
            if step.same_train {
                if transfer_id.is_some() || last.key.alight_seq != edge.key.board_seq {
                    return None;
                }
                vector[7] += 1;
            } else {
                if transfer_id.is_none() && last.to != edge.from {
                    return None;
                }
                let mut required = q.min_transfer;
                if let Some(index) = transfer_id {
                    let transfer = &self.idx.snapshot.transfers[index];
                    required += transfer.min_duration;
                    vector[1] += transfer.cost_fen * i64::from(q.people);
                }
                let buffer = edge.dep - last.arr - required;
                if buffer < 0 {
                    return None;
                }
                step.buffer = Some(buffer);
                vector[6] += (30 - buffer).max(0);
                vector[2] += 1;
            }
        } else if !(q.depart_from..=q.depart_to).contains(&edge.dep) {
            return None;
        }
        vector[3] += 1;
        if vector[2] > i64::from(q.max_transfers) || vector[3] > i64::from(q.max_segments) {
            return None;
        }
        let (leg_status, price) = availability(
            self.idx.offer(&edge.key, self.run.overlay),
            q.people,
            self.run.as_of,
        );
        if leg_status == Status::Unavailable {
            self.unavailable.insert(edge_id);
            return None;
        }
        let ride = edge.arr - edge.dep;
        let rank = self.rank(seat);
        if rank > self.wanted_rank {
            downgraded += ride;
        }
        if q.preferences
            .max_downgrade_minutes
            .is_some_and(|m| downgraded > m)
        {
            return None;
        }
        vector[0] = edge.arr - first;
        vector[1] += price.unwrap_or(0) * i64::from(q.people);
        if q.max_price_fen.is_some_and(|budget| vector[1] > budget) {
            return None;
        }
        vector[4] += ride * rank;
        vector[5] += if seat == "standing" { ride } else { 0 };
        vector[8] = edge.arr - q.depart_from;
        vector[9] = q
            .preferences
            .preferred_departure
            .map_or(0, |p| (first - p).abs());
        let mut via_done = id.map_or(0, |i| self.labels[i].via_done);
        if via_done < self.via.len() {
            for stop in &trip.stops[edge.key.board_seq..=edge.key.alight_seq] {
                if self.via.get(via_done).is_some_and(|&station| {
                    stop.station_id == self.idx.snapshot.stations[station].id
                }) {
                    via_done += 1;
                }
            }
        }
        Some(Label {
            last: step,
            previous: id,
            first_departure: first,
            objectives: vector,
            downgraded,
            via_done,
            status: status.max(leg_status),
        })
    }

    fn push(&mut self, label: Label) -> Option<usize> {
        self.stats.labels_generated += 1;
        let id = self.labels.len();
        if self.run.engine == Engine::Rounds && label.status == Status::Verified {
            let bag = self
                .bags
                .entry(label.state(&self.idx.edges[label.last.edge]))
                .or_default();
            if bag.iter().any(|&i| {
                self.labels[i].downgraded <= label.downgraded
                    && weakly_dominates(&self.labels[i].objectives, &label.objectives)
            }) {
                self.stats.labels_pruned += 1;
                return None;
            }
            bag.retain(|&i| {
                let dominated = label.downgraded <= self.labels[i].downgraded
                    && weakly_dominates(&label.objectives, &self.labels[i].objectives);
                if dominated {
                    self.retired.insert(i);
                    self.stats.labels_pruned += 1;
                }
                !dominated
            });
            bag.push(id);
        }
        self.labels.push(label);
        if self.run.engine != Engine::Dijkstra && self.complete(id) {
            return None;
        }
        Some(id)
    }

    fn complete(&mut self, id: usize) -> bool {
        let label = &self.labels[id];
        let edge = &self.idx.edges[label.last.edge];
        if label.via_done != self.via.len()
            || !self.targets.contains(&edge.to)
            || edge.arr < self.q.arrive_from
        {
            return false;
        }
        self.stats.candidate_count += 1;
        if label.status == Status::Verified {
            if self
                .verified
                .iter()
                .any(|&i| weakly_dominates(&self.labels[i].objectives, &label.objectives))
            {
                self.stats.labels_pruned += 1;
                return true;
            }
            self.verified
                .retain(|&i| !weakly_dominates(&label.objectives, &self.labels[i].objectives));
            self.verified.push(id);
        } else {
            self.pending.push(id);
        }
        true
    }

    fn covered_continuation(&mut self, id: usize) -> bool {
        if self.run.engine != Engine::Rounds || self.verified.is_empty() {
            return false;
        }
        let label = &self.labels[id];
        let edge = &self.idx.edges[label.last.edge];
        let bound = self.lower_bounds[edge.to];
        let mut lower = label.objectives;
        lower[0] = lower[0].saturating_add(bound);
        lower[8] = lower[8].saturating_add(bound);
        lower[3] += 1;
        let covered = self
            .verified
            .iter()
            .any(|&i| weakly_dominates(&self.labels[i].objectives, &lower));
        self.stats.labels_pruned += u64::from(covered);
        covered
    }

    fn leg(&self, step: Step) -> Leg {
        let edge = &self.idx.edges[step.edge];
        let offer = self.idx.offer(&edge.key, self.run.overlay);
        let (status, price) = availability(offer, self.q.people, self.run.as_of);
        let station = |i: usize| self.idx.snapshot.stations[i].id.clone();
        Leg {
            key: edge.key.clone(),
            train_no: self.idx.snapshot.trips[edge.trip].train_no.clone(),
            from: station(edge.from),
            to: station(edge.to),
            from_name: self.idx.snapshot.stations[edge.from].name.clone(),
            to_name: self.idx.snapshot.stations[edge.to].name.clone(),
            depart: local_time(edge.dep),
            arrive: local_time(edge.arr),
            people: self.q.people,
            price_fen: price.map(|price| price * i64::from(self.q.people)),
            status,
            stock: offer.map_or(Stock::Unknown, |o| o.stock.clone()),
            observed_at: offer.map(|o| o.observed_at),
            expires_at: offer.map(|o| o.expires_at),
            source: offer.map(|o| o.source.clone()),
            transfer_buffer: step.buffer,
            cross_station: step
                .transfer
                .map(|i| self.idx.snapshot.transfers[i].clone()),
            possible_seat_change: step.same_train,
        }
    }

    fn itinerary(&self, id: usize) -> Itinerary {
        let label = &self.labels[id];
        let mut legs = Vec::new();
        let mut next = Some(id);
        while let Some(i) = next {
            legs.push(self.leg(self.labels[i].last));
            next = self.labels[i].previous;
        }
        legs.reverse();
        Itinerary {
            objectives: label.objectives,
            status: label.status,
            total_price_fen: legs
                .iter()
                .all(|leg| leg.price_fen.is_some())
                .then_some(label.objectives[1]),
            score: score(&label.objectives, &self.q.preferences.weights),
            legs,
        }
    }

    fn candidates(&self, id: usize) -> Vec<(usize, Option<usize>)> {
        let edge = &self.idx.edges[self.labels[id].last.edge];
        let mut candidates = Vec::new();
        if self.run.engine == Engine::Oracle {
            for (i, next) in self.idx.edges.iter().enumerate() {
                if next.from == edge.to {
                    candidates.push((i, None));
                } else if self.q.allow_cross_station {
                    candidates.extend(
                        self.idx.transfers[edge.to]
                            .iter()
                            .filter(|(to, _)| next.from == *to)
                            .map(|&(_, transfer)| (i, Some(transfer))),
                    );
                }
            }
            return candidates;
        }
        if let Some(edges) = self
            .idx
            .continuations
            .get(&(edge.trip, edge.key.alight_seq))
        {
            candidates.extend(edges.iter().map(|&i| (i, None)));
        }
        if self.labels[id].objectives[2] >= i64::from(self.q.max_transfers) {
            return candidates;
        }
        let earliest = edge.arr + self.q.min_transfer;
        let mut add_departures = |station: usize, time: i64, transfer: Option<usize>| {
            let edges = &self.idx.departures[station];
            let first = edges.partition_point(|&i| self.idx.edges[i].dep < time);
            candidates.extend(
                edges[first..]
                    .iter()
                    .take_while(|&&i| self.idx.edges[i].dep < self.q.arrive_to)
                    .filter(|&&i| self.idx.edges[i].trip != edge.trip)
                    .map(|&i| (i, transfer)),
            );
        };
        add_departures(edge.to, earliest, None);
        if self.q.allow_cross_station {
            for &(to, transfer) in &self.idx.transfers[edge.to] {
                add_departures(
                    to,
                    earliest + self.idx.snapshot.transfers[transfer].min_duration,
                    Some(transfer),
                );
            }
        }
        candidates
    }

    fn visit_oracle(&mut self, id: usize) {
        if self.interrupted() || self.labels[id].objectives[3] >= i64::from(self.q.max_segments) {
            return;
        }
        for (edge, transfer) in self.candidates(id) {
            if self.interrupted() {
                break;
            }
            if let Some(label) = self.extend(Some(id), edge, transfer)
                && let Some(child) = self.push(label)
            {
                self.visit_oracle(child);
            }
        }
    }

    fn visit_rounds(&mut self, roots: Vec<usize>) {
        let mut rounds =
            vec![BTreeMap::<(i64, usize), usize>::new(); usize::from(self.q.max_transfers) + 1];
        for id in roots {
            let time = self.idx.edges[self.labels[id].last.edge].arr;
            rounds[0].insert((time, id), id);
        }
        for round in 0..rounds.len() {
            while let Some((_, id)) = rounds[round].pop_first() {
                if self.interrupted() {
                    return;
                }
                if self.retired.contains(&id)
                    || self.labels[id].objectives[3] >= i64::from(self.q.max_segments)
                    || self.covered_continuation(id)
                {
                    continue;
                }
                for (edge, transfer) in self.candidates(id) {
                    if self.interrupted() {
                        return;
                    }
                    if let Some(label) = self.extend(Some(id), edge, transfer)
                        && let Some(child) = self.push(label)
                    {
                        let next_round = self.labels[child].objectives[2] as usize;
                        rounds[next_round].insert((self.idx.edges[edge].arr, child), child);
                    }
                }
            }
        }
    }

    fn visit_dijkstra(&mut self, roots: Vec<usize>) {
        let mut queue = BinaryHeap::new();
        for id in roots {
            let priority = score(&self.labels[id].objectives, &self.q.preferences.weights);
            queue.push(Priority(priority, id));
        }
        while let Some(Priority(_, id)) = queue.pop() {
            if self.interrupted() {
                return;
            }
            if self.complete(id) {
                if self.labels[id].status == Status::Verified {
                    return;
                }
                continue;
            }
            if self.labels[id].objectives[3] >= i64::from(self.q.max_segments) {
                continue;
            }
            for (edge, transfer) in self.candidates(id) {
                if self.interrupted() {
                    return;
                }
                if let Some(label) = self.extend(Some(id), edge, transfer)
                    && let Some(child) = self.push(label)
                {
                    let priority =
                        score(&self.labels[child].objectives, &self.q.preferences.weights);
                    queue.push(Priority(priority, child));
                }
            }
        }
    }
}

#[derive(Debug, PartialEq)]
struct Priority(f64, usize);
impl Eq for Priority {}
impl PartialOrd for Priority {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Priority {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .0
            .total_cmp(&self.0)
            .then_with(|| other.1.cmp(&self.1))
    }
}

pub fn search(idx: &Index, query: &Query, run: Run<'_>) -> Result<SearchResult, String> {
    search_via(idx, query, &[], run)
}

/// Waypoints are exact stations and must be visited in input order. Each may be
/// an intermediate stop inside a paid segment, not necessarily a transfer.
pub fn search_via(
    idx: &Index,
    query: &Query,
    required: &[String],
    run: Run<'_>,
) -> Result<SearchResult, String> {
    let started = Instant::now();
    query.validate()?;
    let origins: HashSet<_> = idx.places(&query.from).into_iter().collect();
    let targets: HashSet<_> = idx.places(&query.to).into_iter().collect();
    if origins.is_empty() || targets.is_empty() || !origins.is_disjoint(&targets) {
        return Err("车站或城市不存在，或起终点范围重叠".into());
    }
    let mut seen = HashSet::new();
    let via = required
        .iter()
        .map(|code| {
            let station = idx.station_index.get(code).copied().ok_or("途径站不存在")?;
            if !seen.insert(station) || origins.contains(&station) || targets.contains(&station) {
                return Err("途径站须互不相同，并且不同于出发站和到达站");
            }
            Ok(station)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let wanted_rank = idx
        .edges
        .iter()
        .filter(|edge| {
            (query.seat_classes.is_empty() || query.seat_classes.contains(&edge.key.seat_class))
                && (query.allow_standing || edge.key.seat_class != "standing")
        })
        .map(|edge| {
            query
                .preferences
                .seat_rank
                .get(&edge.key.seat_class)
                .copied()
                .unwrap_or(3)
        })
        .min()
        .unwrap_or(0);
    let lower_bounds = if run.engine == Engine::Rounds {
        idx.bounds(&targets)
    } else {
        Vec::new()
    };
    let mut search = Search {
        idx,
        q: query,
        run,
        targets,
        via,
        wanted_rank,
        lower_bounds,
        labels: Vec::new(),
        bags: HashMap::new(),
        retired: HashSet::new(),
        verified: Vec::new(),
        pending: Vec::new(),
        unavailable: HashSet::new(),
        stats: Stats::default(),
        termination: Termination::Complete,
    };
    let mut roots = Vec::new();
    let candidates = if search.run.engine == Engine::Oracle {
        (0..idx.edges.len())
            .filter(|&i| origins.contains(&idx.edges[i].from))
            .collect()
    } else {
        let mut stations: Vec<_> = origins.into_iter().collect();
        stations.sort_unstable();
        stations
            .iter()
            .flat_map(|&station| {
                let edges = &idx.departures[station];
                let left = edges.partition_point(|&i| idx.edges[i].dep < query.depart_from);
                let right = edges.partition_point(|&i| idx.edges[i].dep <= query.depart_to);
                edges[left..right].iter().copied()
            })
            .collect::<Vec<_>>()
    };
    for edge in candidates {
        if search.interrupted() {
            break;
        }
        if let Some(label) = search.extend(None, edge, None)
            && let Some(id) = search.push(label)
        {
            if search.run.engine == Engine::Oracle {
                search.visit_oracle(id);
            } else {
                roots.push(id);
            }
        }
    }
    match search.run.engine {
        Engine::Oracle => {}
        Engine::Dijkstra => search.visit_dijkstra(roots),
        _ => search.visit_rounds(roots),
    }
    let mut itineraries: Vec<_> = search
        .verified
        .iter()
        .map(|&id| search.itinerary(id))
        .collect();
    let mut pending: Vec<_> = search
        .pending
        .iter()
        .map(|&id| search.itinerary(id))
        .collect();
    rerank(&mut itineraries, &query.preferences.weights);
    rerank(&mut pending, &query.preferences.weights);
    let unresolved = pending
        .iter()
        .filter(|p| {
            !itineraries
                .iter()
                .any(|v| weakly_dominates(&v.objectives, &p.objectives))
        })
        .count();
    let weighted_unresolved = pending
        .first()
        .is_some_and(|p| itineraries.first().is_none_or(|v| p.score < v.score));
    let complete = search.termination == Termination::Complete && query.mode == Mode::Deep;
    let dijkstra = search.run.engine == Engine::Dijkstra;
    let coverage = Coverage {
        snapshot: idx.snapshot.version.clone(),
        source: idx.snapshot.source.clone(),
        simulated: idx.snapshot.simulated,
        snapshot_observed_at: idx.snapshot.observed_at,
        as_of: search.run.as_of,
        verified_candidates: itineraries.len(),
        pending_candidates: pending.len(),
        blocked_opportunities: unresolved,
        pareto_certified: complete && !dijkstra && unresolved == 0,
        weighted_certified: complete && !weighted_unresolved,
        approximate: query.mode == Mode::Fast,
    };
    search.stats.compute_ms = started.elapsed().as_secs_f64() * 1000.;
    search.stats.unavailable_edges = search.unavailable.len();
    let termination = if search.termination == Termination::Complete && unresolved > 0 {
        Termination::SnapshotIncomplete
    } else {
        search.termination
    };
    Ok(SearchResult {
        itineraries,
        pending,
        coverage,
        termination,
        stats: search.stats,
    })
}

/// Classical earliest-arrival rounds on a timetable with all intervals enabled.
/// No fares, inventory filtering, through-ticket splits, or cross-station edges.
pub fn raptor_arrival(idx: &Index, q: &Query) -> Result<Option<Minute>, String> {
    q.validate()?;
    if q.allow_cross_station
        || !q.train_kinds.is_empty()
        || !q.seat_classes.is_empty()
        || q.max_price_fen.is_some()
        || q.preferences.max_downgrade_minutes.is_some()
        || q.arrive_from > q.depart_from
        || q.max_segments <= q.max_transfers
    {
        return Err("到达基线仅支持普通同站换乘及完整时刻表".into());
    }
    let origins: HashSet<_> = idx.places(&q.from).into_iter().collect();
    let targets = idx.places(&q.to);
    if origins.is_empty() || targets.is_empty() || targets.iter().any(|i| origins.contains(i)) {
        return Err("出发或到达站无效".into());
    }
    let mut previous = vec![i64::MAX; idx.departures.len()];
    let mut marked = origins.clone();
    for round in 0..=q.max_transfers {
        let routes: std::collections::BTreeSet<_> = marked
            .iter()
            .flat_map(|&station| idx.patterns_at[station].iter().copied())
            .collect();
        let mut arrival = previous.clone();
        for route in routes {
            // Enumerate active trips within the pattern so overtaking is harmless.
            for &trip in &idx.patterns[route] {
                let mut boarded = false;
                for stop in &idx.snapshot.trips[trip].stops {
                    let station = idx.station_index[&stop.station_id];
                    if boarded {
                        arrival[station] = arrival[station].min(stop.arr_abs);
                    } else if round == 0 {
                        boarded = origins.contains(&station)
                            && (q.depart_from..=q.depart_to).contains(&stop.dep_abs);
                    } else {
                        boarded = previous[station].saturating_add(q.min_transfer) <= stop.dep_abs;
                    }
                }
            }
        }
        marked = arrival
            .iter()
            .zip(&previous)
            .enumerate()
            .filter_map(|(station, (new, old))| (new < old).then_some(station))
            .collect();
        previous = arrival;
        if marked.is_empty() {
            break;
        }
    }
    let best = targets
        .iter()
        .map(|&to| previous[to])
        .min()
        .unwrap_or(i64::MAX);
    Ok((best <= q.arrive_to).then_some(best))
}
