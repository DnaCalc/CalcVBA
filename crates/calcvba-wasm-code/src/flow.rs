//! Control flow for WebAssembly, which has nested blocks and loops but no jumps.
//!
//! The blocks of a function are put in reverse postorder with their dominators. A jump back to a
//! block that dominates it is a loop. VBA can also jump into the middle of a loop (`Resume`,
//! `GoTo`); every target of such a jump is then reached through one dispatcher, a loop around the
//! whole function that branches on a number. The loops without such a jump stay loops.

use std::collections::BTreeSet;

/// The node that is not a block of the function: the dispatcher.
pub(crate) struct Flow {
    /// Reachable nodes in reverse postorder. With a dispatcher it is the first.
    pub(crate) order: Vec<usize>,
    /// Position in `order`, `usize::MAX` for an unreachable node.
    pub(crate) position: Vec<usize>,
    /// Children in the dominator tree that several jumps, or a table, reach: the last first.
    pub(crate) merges: Vec<Vec<usize>>,
    pub(crate) is_merge: Vec<bool>,
    pub(crate) is_loop: Vec<bool>,
    /// Blocks in the dominator tree below each node, itself included.
    pub(crate) size: Vec<usize>,
    /// The number of the dispatcher and the blocks it reaches; the function's first block leads.
    pub(crate) dispatcher: Option<(usize, Vec<usize>)>,
}

impl Flow {
    /// `successors` by block; `tables` names the blocks that end with a jump table.
    pub(crate) fn new(entry: usize, successors: &[Vec<usize>], tables: &[bool]) -> Self {
        let mut dispatched = BTreeSet::new();
        loop {
            let (flow, bad) = Self::attempt(entry, successors, tables, &dispatched);
            if bad.is_empty() {
                return flow;
            }
            dispatched.extend(bad);
        }
    }

    /// The flow with these blocks behind the dispatcher, and the targets of the jumps into loops
    /// that are left.
    fn attempt(
        entry: usize,
        successors: &[Vec<usize>],
        tables: &[bool],
        dispatched: &BTreeSet<usize>,
    ) -> (Self, Vec<usize>) {
        let count = successors.len();
        let hub = count;
        let mut graph = successors.to_vec();
        let mut root = entry;
        let mut dispatcher = None;
        if !dispatched.is_empty() {
            for targets in &mut graph {
                for target in targets.iter_mut() {
                    if dispatched.contains(target) {
                        *target = hub;
                    }
                }
            }
            let mut reached = vec![entry];
            reached.extend(dispatched.iter().copied().filter(|block| *block != entry));
            graph.push(reached.clone());
            root = hub;
            dispatcher = Some((hub, reached));
        }
        let order = reverse_postorder(root, &graph);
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
        let dominates = |above: usize, mut below: usize| {
            while below > above {
                below = dominator[below];
            }
            below == above
        };
        let mut is_loop = vec![false; graph.len()];
        let mut is_merge = vec![false; graph.len()];
        let mut bad = Vec::new();
        for (at, node) in order.iter().enumerate() {
            let mut forward = 0;
            for from in &predecessors[at] {
                if *from < at {
                    forward += 1;
                    let table = order[*from] == hub || tables.get(order[*from]) == Some(&true);
                    forward += usize::from(table);
                } else if dominates(at, *from) {
                    is_loop[*node] = true;
                } else {
                    bad.push(*node);
                }
            }
            is_merge[*node] = forward > 1;
        }
        let mut size = vec![0; graph.len()];
        let mut merges = vec![Vec::new(); graph.len()];
        for at in (0..order.len()).rev() {
            let node = order[at];
            size[node] += 1;
            if at > 0 {
                let above = order[dominator[at]];
                size[above] += size[node];
                if is_merge[node] {
                    merges[above].push(node);
                }
            }
        }
        let flow = Self {
            order,
            position,
            merges,
            is_merge,
            is_loop,
            size,
            dispatcher,
        };
        (flow, bad)
    }
}

fn reverse_postorder(root: usize, graph: &[Vec<usize>]) -> Vec<usize> {
    let mut seen = vec![false; graph.len()];
    let mut order = Vec::new();
    let mut stack = vec![(root, 0)];
    seen[root] = true;
    while let Some((node, next)) = stack.last_mut() {
        // The last target first, so that the first one comes right after its jump.
        let targets = &graph[*node];
        if *next < targets.len() {
            let target = targets[targets.len() - 1 - *next];
            *next += 1;
            if !seen[target] {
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

    #[test]
    fn a_loop_stays_a_loop() {
        let flow = Flow::new(0, &[vec![1], vec![2, 3], vec![1], vec![]], &[false; 4]);
        assert!(flow.dispatcher.is_none());
        assert!(flow.is_loop[1] && !flow.is_loop[0]);
    }

    #[test]
    fn a_jump_into_a_loop_goes_through_the_dispatcher() {
        // 1 and 2 form a loop that 0 enters at both.
        let graph = [vec![1, 2], vec![2, 3], vec![1], vec![4], vec![4, 5], vec![]];
        let flow = Flow::new(0, &graph, &[false; 6]);
        let (hub, reached) = flow.dispatcher.as_ref().expect("a dispatcher");
        assert_eq!(flow.order[0], *hub);
        assert_eq!(reached[0], 0);
        assert!(flow.is_loop[*hub]);
        // The other loop is not affected.
        assert!(flow.is_loop[4] && !reached.contains(&4));
    }
}
