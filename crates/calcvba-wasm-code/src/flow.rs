//! Control flow for WebAssembly, which has nested blocks and loops but no jumps.
//!
//! The blocks of a function are put in reverse postorder with their dominators. A jump back to a
//! block that dominates it is a loop. VBA can also jump into the middle of a loop, in two ways:
//!
//! - `On Error GoTo` and `Resume` jump from rarely used code to any statement. For these an
//!   innermost loop gets a copy of its body in front of it, which does the rest of one pass and
//!   goes on to the loop. The loop itself is then entered only at its first block, and the engine
//!   optimizes it nearly as well as one without an error handler. When there are more loops
//!   around, the jump goes through their headers. A header first looks at a number that says
//!   where to go on, which is one test for each pass.
//! - `GoTo` jumps from ordinary code, and then every jump to the first block of the loop goes
//!   through the dispatcher, a loop around the whole function that branches on the number.
//!
//! An error handler is itself reached from inside the loops that it goes back to. All jumps to it
//! go through the dispatcher.

use std::collections::{BTreeMap, BTreeSet};

/// A loop with more instructions is not copied. One more test for each pass is little there.
const MAX_COPY: usize = 2000;

/// Where a number leads from one place.
pub(crate) struct Route {
    pub(crate) number: usize,
    pub(crate) next: usize,
    /// `next` is the target and not a loop around it.
    pub(crate) arrives: bool,
}

/// A jump that goes to another node first and gives it a number.
#[derive(Clone, Copy)]
pub(crate) struct Detour {
    pub(crate) number: usize,
    pub(crate) through: usize,
}

pub(crate) struct Flow {
    /// By node: its block. A node after the blocks is a copy, or the dispatcher, which has none.
    pub(crate) block: Vec<usize>,
    /// The jumps that lead to a copy, by node and target block.
    moved: BTreeMap<(usize, usize), usize>,
    /// The first node: the function's first block, or the dispatcher.
    pub(crate) root: usize,
    /// Position in reverse postorder, `usize::MAX` for an unreachable node.
    pub(crate) position: Vec<usize>,
    /// Children in the dominator tree that several jumps, or a table, reach: the last first.
    pub(crate) merges: Vec<Vec<usize>>,
    pub(crate) is_merge: Vec<bool>,
    pub(crate) is_loop: Vec<bool>,
    /// Blocks in the dominator tree below each node, itself included.
    pub(crate) size: Vec<usize>,
    /// The dispatcher's node; the function's first block has number 0 there.
    pub(crate) dispatcher: Option<usize>,
    /// By node: where the numbers lead from the dispatcher and the headers of loops.
    pub(crate) routes: BTreeMap<usize, Vec<Route>>,
    detours: BTreeMap<(usize, usize), Detour>,
}

struct Order {
    order: Vec<usize>,
    position: Vec<usize>,
    predecessors: Vec<Vec<usize>>,
    dominator: Vec<usize>,
}

impl Order {
    /// `cold` tells of a node whether it is rarely used.
    fn new(root: usize, graph: &[Vec<usize>], cold: impl Fn(usize) -> bool) -> Self {
        let order = reverse_postorder(root, graph, cold);
        let mut position = vec![usize::MAX; graph.len()];
        for (at, node) in order.iter().enumerate() {
            position[*node] = at;
        }
        let mut predecessors = vec![Vec::new(); order.len()];
        for (at, node) in order.iter().enumerate() {
            for target in &graph[*node] {
                predecessors[position[*target]].push(at);
            }
        }
        let dominator = dominators(&predecessors);
        Self {
            order,
            position,
            predecessors,
            dominator,
        }
    }

    /// By position.
    fn dominates(&self, above: usize, mut below: usize) -> bool {
        while below > above {
            below = self.dominator[below];
        }
        below == above
    }

    /// The jumps back, by position of their target, and whether it dominates all of them.
    fn backward(&self, at: usize) -> Option<bool> {
        let mut back = self.predecessors[at].iter().filter(|from| **from >= at);
        let first = back.next()?;
        Some(self.dominates(at, *first) && back.all(|from| self.dominates(at, *from)))
    }

    /// Blocks that are the target of a jump back without dominating it.
    fn entered_inside(&self) -> Vec<usize> {
        let bad = |at: &usize| self.backward(*at) == Some(false);
        (0..self.order.len())
            .filter(bad)
            .map(|at| self.order[at])
            .collect()
    }

    /// For each node the headers of the loops around it, the outermost first. A header is not
    /// in its own loop.
    fn loops(&self) -> Vec<Vec<usize>> {
        let mut around = vec![Vec::new(); self.position.len()];
        let mut seen = vec![usize::MAX; self.order.len()];
        for at in 0..self.order.len() {
            if self.backward(at) != Some(true) {
                continue;
            }
            seen[at] = at;
            let back = self.predecessors[at].iter().filter(|from| **from >= at);
            let mut left: Vec<usize> = back.copied().collect();
            while let Some(inside) = left.pop() {
                if seen[inside] != at {
                    seen[inside] = at;
                    around[self.order[inside]].push(self.order[at]);
                    left.extend(&self.predecessors[inside]);
                }
            }
        }
        around
    }
}

/// What [`Flow::new`] is made from, by block.
pub(crate) struct Blocks {
    pub(crate) successors: Vec<Vec<usize>>,
    /// Ends with a jump table.
    pub(crate) table: Vec<bool>,
    /// Rarely runs.
    pub(crate) cold: Vec<bool>,
    /// Its instructions.
    pub(crate) weight: Vec<usize>,
}

impl Flow {
    /// The first block is block 0.
    pub(crate) fn new(blocks: &Blocks) -> Self {
        let order = Order::new(0, &blocks.successors, |block| blocks.cold[block]);
        if order.entered_inside().is_empty() {
            let mut flow = Self {
                block: (0..blocks.successors.len()).collect(),
                moved: BTreeMap::new(),
                root: 0,
                position: Vec::new(),
                merges: Vec::new(),
                is_merge: Vec::new(),
                is_loop: Vec::new(),
                size: Vec::new(),
                dispatcher: None,
                routes: BTreeMap::new(),
                detours: BTreeMap::new(),
            };
            flow.finish(order, &blocks.successors, blocks);
            return flow;
        }
        let mut dispatched = BTreeSet::new();
        loop {
            match Self::with_detours(blocks, &dispatched) {
                Ok(flow) => return flow,
                Err(more) => dispatched.extend(more),
            }
        }
    }

    /// Or the blocks that the dispatcher has to lead to as well.
    fn with_detours(
        blocks: &Blocks,
        dispatched: &BTreeSet<usize>,
    ) -> Result<Self, BTreeSet<usize>> {
        let count = blocks.successors.len();
        let hub = count;
        let leads: Vec<usize> = std::iter::once(0)
            .chain(dispatched.iter().copied().filter(|block| *block != 0))
            .collect();
        // Without the jumps from rarely used code to other code the loops show.
        let mut graph = blocks.successors.clone();
        let mut rare = Vec::new();
        for (from, targets) in graph.iter_mut().enumerate() {
            for target in targets.iter_mut() {
                if dispatched.contains(target) {
                    *target = hub;
                }
            }
            if blocks.cold[from] {
                targets.retain(|target| {
                    let stays = *target == hub || blocks.cold[*target];
                    if !stays {
                        rare.push((from, *target));
                    }
                    stays
                });
            }
        }
        graph.push(leads.clone());
        keep_reachable(hub, &mut graph, &mut rare);
        let cold = |block: usize| blocks.cold.get(block) == Some(&true);
        let order = Order::new(hub, &graph, cold);
        let mut around = order.loops();
        for headers in &mut around {
            headers.retain(|header| *header != hub);
        }
        let outside = |from: usize, header: usize| {
            !order.dominates(order.position[header], order.position[from])
        };
        rare.retain(|(from, target)| {
            let headers = &around[*target];
            order.position[*from] != usize::MAX
                && headers.iter().any(|header| outside(*from, *header))
        });
        let rare: BTreeSet<(usize, usize)> = rare.into_iter().collect();

        let mut flow = Self {
            block: (0..count).collect(),
            moved: BTreeMap::new(),
            root: hub,
            position: Vec::new(),
            merges: Vec::new(),
            is_merge: Vec::new(),
            is_loop: Vec::new(),
            size: Vec::new(),
            dispatcher: Some(hub),
            routes: BTreeMap::new(),
            detours: BTreeMap::new(),
        };
        flow.block.push(usize::MAX);
        let copied = flow.copy_loops(blocks, &order, &around, &rare);

        let mut numbers = BTreeMap::new();
        for (number, next) in leads.iter().copied().enumerate() {
            numbers.insert(next, number);
            flow.routes.entry(hub).or_default().push(Route {
                number,
                next,
                arrives: true,
            });
        }
        let mut graph = Vec::with_capacity(flow.block.len());
        let mut ways = BTreeSet::new();
        for node in 0..flow.block.len() {
            let from = flow.block[node];
            if node == hub {
                graph.push(leads.clone());
                continue;
            }
            let mut targets = blocks.successors[from].clone();
            for next in &mut targets {
                let block = *next;
                let target = flow.target(node, block);
                *next = target;
                if dispatched.contains(&block) {
                    let number = numbers[&block];
                    let through = hub;
                    flow.detours
                        .insert((node, target), Detour { number, through });
                    *next = hub;
                } else if rare.contains(&(from, block)) {
                    let way = around[block].iter().copied();
                    let way = way.filter(|header| copied.get(&target) != Some(header));
                    let way: Vec<usize> = way.skip_while(|one| !outside(from, *one)).collect();
                    if let Some(through) = way.first().copied() {
                        let new = numbers.len();
                        let number = *numbers.entry(target).or_insert(new);
                        flow.detours
                            .insert((node, target), Detour { number, through });
                        ways.insert((target, way));
                        *next = through;
                    }
                }
            }
            graph.push(targets);
        }
        let mut routed = BTreeSet::new();
        for (target, way) in ways {
            let next = way[1..].iter().chain([&target]);
            for (from, next) in way.iter().zip(next) {
                if routed.insert((*from, *next, target)) {
                    graph[*from].push(*next);
                    flow.routes.entry(*from).or_default().push(Route {
                        number: numbers[&target],
                        next: *next,
                        arrives: *next == target,
                    });
                }
            }
        }

        let order = Order::new(hub, &graph, |node| cold(flow.block[node]));
        let entered = order.entered_inside();
        if entered.is_empty() {
            flow.finish(order, &graph, blocks);
            return Ok(flow);
        }
        // Rarely used code is dispatched first. That may be all it takes.
        let rare = entered.iter().flat_map(|node| {
            let at = order.position[*node];
            let back = order.predecessors[at].iter().copied();
            back.filter(move |from| *from >= at).chain([at])
        });
        let rare = rare.filter_map(|at| flow.start_of_cold(at, blocks, &order));
        let rare: BTreeSet<usize> = rare.filter(|block| !dispatched.contains(block)).collect();
        Err(if rare.is_empty() {
            entered.iter().map(|node| flow.block[*node]).collect()
        } else {
            rare
        })
    }

    /// The first of the rarely used blocks that lead to the one at this position.
    fn start_of_cold(&self, mut at: usize, blocks: &Blocks, order: &Order) -> Option<usize> {
        let block = |at: usize| self.block[order.order[at]];
        let cold = |at: usize| blocks.cold.get(block(at)) == Some(&true);
        if !cold(at) {
            return None;
        }
        while cold(order.dominator[at]) {
            at = order.dominator[at];
        }
        Some(block(at))
    }

    /// Copy what the jumps reach in the innermost loops around their targets. Returns, by copy,
    /// the header of its loop.
    fn copy_loops(
        &mut self,
        blocks: &Blocks,
        order: &Order,
        around: &[Vec<usize>],
        rare: &BTreeSet<(usize, usize)>,
    ) -> BTreeMap<usize, usize> {
        let mut copied = BTreeMap::new();
        let mut copy_of = BTreeMap::new();
        let headers = rare.iter().filter_map(|(_, target)| around[*target].last());
        for header in headers.copied().collect::<BTreeSet<usize>>() {
            let inside = |node: usize| around[node].contains(&header);
            let count = blocks.successors.len();
            let body: Vec<usize> = (0..count).filter(|node| inside(*node)).collect();
            // Another loop inside, or one that only the dispatcher can make.
            let circle = body.iter().any(|from| {
                let mut targets = blocks.successors[*from].iter();
                targets.any(|to| inside(*to) && order.position[*to] <= order.position[*from])
            });
            if circle || body.iter().map(|node| blocks.weight[*node]).sum::<usize>() > MAX_COPY {
                continue;
            }
            let entered = rare.iter().map(|(_, target)| *target);
            let mut left: Vec<usize> = entered.filter(|target| inside(*target)).collect();
            while let Some(block) = left.pop() {
                if copy_of.contains_key(&block) {
                    continue;
                }
                copy_of.insert(block, self.block.len());
                copied.insert(self.block.len(), header);
                self.block.push(block);
                let targets = blocks.successors[block].iter().copied();
                left.extend(targets.filter(|target| inside(*target)));
            }
        }
        for (node, from) in self.block.iter().enumerate() {
            for target in blocks.successors.get(*from).into_iter().flatten() {
                let Some(copy) = copy_of.get(target) else {
                    continue;
                };
                let stays = copied.get(&node) == copied.get(copy);
                if stays || rare.contains(&(*from, *target)) {
                    self.moved.insert((node, *target), *copy);
                }
            }
        }
        copied
    }

    fn finish(&mut self, order: Order, graph: &[Vec<usize>], blocks: &Blocks) {
        self.is_loop = vec![false; graph.len()];
        self.is_merge = vec![false; graph.len()];
        for (at, node) in order.order.iter().enumerate() {
            self.is_loop[*node] = order.backward(at).is_some();
            let forward = order.predecessors[at].iter().filter(|from| **from < at);
            let jumps = forward.map(|from| {
                let block = self.block[order.order[*from]];
                1 + usize::from(blocks.table.get(block) == Some(&true))
            });
            self.is_merge[*node] = jumps.sum::<usize>() > 1;
        }
        let routed = self.routes.values().flatten().map(|route| route.next);
        for node in routed.chain(self.detours.values().map(|detour| detour.through)) {
            self.is_merge[node] = Some(node) != self.dispatcher;
        }
        self.size = vec![0; graph.len()];
        self.merges = vec![Vec::new(); graph.len()];
        for at in (0..order.order.len()).rev() {
            let node = order.order[at];
            self.size[node] += 1;
            if at > 0 {
                let above = order.order[order.dominator[at]];
                self.size[above] += self.size[node];
                if self.is_merge[node] {
                    self.merges[above].push(node);
                }
            }
        }
        self.position = order.position;
    }

    /// The node that a jump of a node to a block leads to.
    pub(crate) fn target(&self, from: usize, block: usize) -> usize {
        self.moved.get(&(from, block)).copied().unwrap_or(block)
    }

    pub(crate) fn detour(&self, from: usize, target: usize) -> Option<Detour> {
        self.detours.get(&(from, target)).copied()
    }
}

/// Put a jump back for everything that nothing else reaches.
fn keep_reachable(root: usize, graph: &mut [Vec<usize>], jumps: &mut Vec<(usize, usize)>) {
    let mut reached = vec![false; graph.len()];
    let mut left = vec![root];
    loop {
        while let Some(node) = left.pop() {
            if !std::mem::replace(&mut reached[node], true) {
                left.extend(&graph[node]);
            }
        }
        let only = |(from, target): &(usize, usize)| reached[*from] && !reached[*target];
        let Some(at) = jumps.iter().position(only) else {
            return;
        };
        let (from, target) = jumps.swap_remove(at);
        graph[from].push(target);
        left.push(target);
    }
}

/// The first target of a jump comes right after it, except that rarely used ones come before the
/// others: their code is short, and a value they use then ends there and not after all the rest.
fn reverse_postorder(
    root: usize,
    graph: &[Vec<usize>],
    cold: impl Fn(usize) -> bool,
) -> Vec<usize> {
    let mut seen = vec![false; graph.len()];
    let mut order = Vec::new();
    let mut stack = vec![(root, 0)];
    seen[root] = true;
    while let Some((node, next)) = stack.last_mut() {
        // What is visited last comes first.
        let targets = &graph[*node];
        if *next < 2 * targets.len() {
            let target = targets[targets.len() - 1 - *next % targets.len()];
            let now = cold(target) == (*next >= targets.len());
            *next += 1;
            if now && !seen[target] {
                seen[target] = true;
                stack.push((target, 0));
            }
        } else {
            order.push(*node);
            stack.pop();
        }
    }
    order.reverse();
    order
}

/// By position in reverse postorder (Cooper, Harvey and Kennedy).
fn dominators(predecessors: &[Vec<usize>]) -> Vec<usize> {
    let mut dominator = vec![usize::MAX; predecessors.len()];
    dominator[0] = 0;
    loop {
        let mut changed = false;
        for at in 1..predecessors.len() {
            let mut found = usize::MAX;
            for from in &predecessors[at] {
                if dominator[*from] == usize::MAX {
                    continue;
                }
                if found == usize::MAX {
                    found = *from;
                    continue;
                }
                let mut other = *from;
                while found != other {
                    while found > other {
                        found = dominator[found];
                    }
                    while other > found {
                        other = dominator[other];
                    }
                }
            }
            if dominator[at] != found {
                dominator[at] = found;
                changed = true;
            }
        }
        if !changed {
            return dominator;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(successors: &[&[usize]], cold: &[usize], weight: usize) -> Flow {
        let count = successors.len();
        Flow::new(&Blocks {
            successors: successors.iter().map(|one| one.to_vec()).collect(),
            table: vec![false; count],
            cold: (0..count).map(|block| cold.contains(&block)).collect(),
            weight: vec![weight; count],
        })
    }

    #[test]
    fn a_loop_with_one_entry_needs_no_dispatcher() {
        let flow = flow(&[&[1], &[2, 3], &[1], &[]], &[], 1);
        assert!(flow.dispatcher.is_none());
        assert!(flow.is_loop[1] && !flow.is_loop[0]);
    }

    #[test]
    fn a_goto_into_a_loop_goes_through_the_dispatcher() {
        // 1 and 2 jump to each other and 0 to both. 4 is a loop by itself.
        let flow = flow(&[&[1, 2], &[2], &[1, 3], &[4], &[4, 5], &[]], &[], 1);
        let hub = flow.dispatcher.expect("a dispatcher");
        assert_eq!((flow.root, flow.routes[&hub][0].next), (hub, 0));
        assert!(flow.is_loop[hub]);
        // The other loop is not affected.
        assert!(flow.is_loop[4] && flow.detour(3, 4).is_none());
    }

    // 1 is a loop around the loop 2 and 3. The handler 5 is reached from 0 and 3 and resumes in 3.
    const NESTED: [&[usize]; 6] = [&[1, 5], &[2, 4], &[3, 1], &[2, 5], &[], &[3, 4]];

    #[test]
    fn a_handler_continues_in_a_copy_of_the_inner_loop() {
        let flow = flow(&NESTED, &[5], 1);
        let hub = flow.dispatcher.expect("a dispatcher");
        assert!(flow.is_loop[1] && flow.is_loop[2]);
        assert!(flow.detour(3, 2).is_none() && flow.detour(2, 1).is_none());
        assert_eq!(flow.detour(3, 5).map(|detour| detour.through), Some(hub));
        // The copy of 3 goes on to the loop.
        let copy = flow.target(5, 3);
        assert_eq!((flow.block[copy], flow.target(copy, 2)), (3, 2));
        assert_eq!(flow.target(2, 3), 3);
        assert_eq!(flow.detour(5, copy).map(|detour| detour.through), Some(1));
        assert!(flow.routes.contains_key(&1) && !flow.routes.contains_key(&2));
    }

    #[test]
    fn a_handler_goes_through_the_headers_of_large_loops() {
        let flow = flow(&NESTED, &[5], MAX_COPY + 1);
        let detour = flow.detour(5, 3).expect("a number");
        let way = |from| {
            let mut routes = flow.routes[&from].iter();
            let route = routes.find(|route| route.number == detour.number);
            route.map(|route| (route.next, route.arrives))
        };
        assert_eq!(
            (detour.through, way(1), way(2)),
            (1, Some((2, false)), Some((3, true)))
        );
    }

    #[test]
    fn only_the_handler_of_a_single_loop_is_behind_the_dispatcher() {
        // 5 resumes at the start of the loop 2 and 3 and inside.
        let flow = flow(&[&[2, 5], &[], &[3, 4], &[2, 5], &[], &[3, 2, 4]], &[5], 1);
        assert!(flow.is_loop[2] && flow.detour(3, 2).is_none() && flow.detour(0, 2).is_none());
        assert!(flow.detour(0, 5).is_some() && flow.detour(5, 2).is_none());
        assert!(flow.detour(5, flow.target(5, 3)).is_none());
        assert_eq!(flow.routes.len(), 1);
    }
}
