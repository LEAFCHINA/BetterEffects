//! Compatibility with whole-array brushes. Remove this file once 0.2.19
//! stores independent strokes.
use super::*;
use loro::{
    ID, IdSpan, JsonMapOp::Insert, JsonOpContent::Map, LoroValue::String as Text, TreeID,
    VersionVector,
};

const DATA: &str = "param:0000";
const MODES: &str = "param:50010";
const EDGE: &str = "param:50005";
const MERGE: &str = r#"{"label":"Object Matte Stroke Merge","paint":true}"#;
const N: usize = 6;
type Arrays = [Vec<f64>; 2];
type Step = (SublayerId, Revert);

pub(super) fn brush(msg: &str) -> bool {
    msg.contains("Object Matte Stroke ") || msg.contains("Refine Edge Stroke")
}

#[derive(Debug)]
pub(super) struct Stroke {
    id: ID,
    start: usize,
    tail: Arrays,
}

fn floats(v: Option<&Value>) -> &[f64] {
    match v {
        Some(Value::FloatList(a)) => a,
        _ => &[],
    }
}

fn read(layer: &Sublayer, path: &PrimPath, attr: &str, start: usize) -> Arrays {
    let get = |attr| floats(layer.attr(path, attr).and_then(|a| a.value.as_ref()));
    let data = get(attr).get(start..).unwrap_or_default();
    let mut modes = get(MODES).get(start / N..).unwrap_or_default().to_vec();
    modes.resize(data.len() / N, 0.);
    [data.to_vec(), modes]
}

pub(super) fn remember(stage: &Stage, label: &str, edits: &[Step]) -> Option<Box<Stroke>> {
    let (key, edit) = edits.last().filter(|_| brush(label))?;
    let Op::SetValue { path, attr, value } = &edit.op else {
        return None;
    };
    let layer = stage.sublayers.get(key)?;
    let start = floats(value.as_ref()).len();
    let tail = read(layer, path, attr, start);
    let len = tail[0].len();
    if !matches!(attr.as_str(), DATA | EDGE) || len == 0 || !len.is_multiple_of(N) {
        return None;
    }
    let id = layer.last_own_op();
    Some(Box::new(Stroke { id, start, tail }))
}

fn ops(path: &PrimPath, attr: &str, [data, modes]: Arrays) -> impl Iterator<Item = Op> {
    let set = |attr: &str, v| Op::SetValue {
        path: path.clone(),
        attr: attr.into(),
        value: Some(Value::FloatList(v)),
    };
    [set(MODES, modes), set(attr, data)]
        .into_iter()
        .skip(usize::from(attr == EDGE))
}

impl Stroke {
    fn find(&self, data: &[f64]) -> Option<usize> {
        (0..data.len().saturating_sub(N - 1))
            .step_by(N)
            .rev()
            .find(|&at| data[at + 3] == self.tail[0][3] && data[at..].starts_with(&self.tail[0]))
    }
}

impl UndoEntry {
    pub(super) fn spare(&self, stage: &Stage) -> Option<Vec<Step>> {
        let stroke = self.stroke.as_ref()?;
        let (key, edit) = self.first_revert()?;
        let Op::SetValue { attr, value, .. } = &edit.op else {
            return None;
        };
        let layer = stage.sublayers.get(key)?;
        let path = layer.node_path(layer.reverts(edit)?)?;
        let [mut data, mut modes] = read(layer, path, attr, 0);
        if data.strip_suffix(stroke.tail[0].as_slice()) == Some(floats(value.as_ref())) {
            return None;
        }
        let mut edits = Vec::new();
        if let Some(at) = stroke.find(&data) {
            data.drain(at..at + stroke.tail[0].len());
            modes.drain(at / N..at / N + stroke.tail[1].len());
            for op in ops(path, attr, [data, modes]) {
                edits.push((key.clone(), op.into()));
            }
            // Match `UndoEntry::edits` storage order (reverse application order).
            edits.reverse();
        }
        Some(edits)
    }
}

// Older editors cannot repair their own lost append. Only decode their final
// pair of writes, and only when our branch won.
fn legacy(layer: &Sublayer, node: TreeID, span: IdSpan, attr: &str) -> Option<Arrays> {
    let write = layer.doc().export_json_in_id_span(span).pop()?;
    let value = |name| {
        let map = layer.attr_map(node, name)?;
        write.ops.iter().rev().find_map(|op| match &op.content {
            Map(Insert {
                key,
                value: Text(s),
            }) if key == "value" && op.container == map => serde_json::from_str(s).ok(),
            _ => None,
        })
    };
    let Value::FloatList(data) = value(attr)? else {
        return None;
    };
    let mut modes = floats(value(MODES).as_ref()).to_vec();
    modes.resize(data.len() / N, 0.);
    Some([data, modes])
}

impl Stage {
    pub(super) fn mend(&mut self, key: &SublayerId, vv: &VersionVector, out: &mut Vec<Change>) {
        let layer = self.sublayers.get_mut(key).expect("imported");
        let mut groups: FxHashMap<_, Vec<_>> = FxHashMap::default();
        for entry in self.undo.values_mut().flatten() {
            if let Some(stroke) = &mut entry.stroke
                && let Some((id, edit)) = entry.edits.last()
                && id == key
                && let Op::SetValue { attr, .. } = &edit.op
                && let Some(node) = layer.reverts(edit)
            {
                groups.entry((node, attr)).or_default().push(stroke);
            }
        }
        if groups.is_empty() {
            return;
        }
        let after = layer.version();
        for ((node, attr), mut ours) in groups {
            let Some(map) = layer.attr_map(node, attr) else {
                continue;
            };
            let Some(path) = layer.node_path(node).cloned() else {
                continue;
            };
            let mut merged = None;
            let mut changed = false;
            for span in after.sub_iter(vv) {
                let mut end = span.counter.end;
                while end > span.counter.start {
                    let doc = layer.doc();
                    let last = ID::new(span.peer, end - 1);
                    let Some(c) = doc.get_change(last) else { break };
                    let start = span.counter.start.max(c.id.counter).max(end - 2);
                    let range = IdSpan::new(span.peer, start, end);
                    let count = (end - start) as usize;
                    end = c.id.counter;
                    if !brush(c.message())
                        || !doc
                            .get_changed_containers_in(ID::new(span.peer, start), count)
                            .contains(&map)
                    {
                        continue;
                    }
                    let Some(knew) = doc.frontiers_to_vv(&c.deps) else {
                        break;
                    };
                    let active = ours.iter().filter(|s| !knew.includes_id(s.id));
                    let Some(first) = active.clone().next() else {
                        break;
                    };
                    let start = first.start;
                    let [data, modes] = merged.get_or_insert_with(|| read(layer, &path, attr, 0));
                    let before = data.len();
                    for s in active {
                        if s.find(data).is_none() {
                            data.extend(&s.tail[0]);
                            modes.extend(&s.tail[1]);
                        }
                    }
                    if data.len() == before
                        && !c.message().contains("\"paint\"")
                        && !c.message().contains("\"undo\"")
                        && let Some([v, flags]) = legacy(layer, node, range, attr)
                        && let Some(extra) = data.get(..start).and_then(|p| v.strip_prefix(p))
                        && extra.len().is_multiple_of(N)
                        && !data.ends_with(extra)
                    {
                        data.extend(extra);
                        modes.extend(&flags[start / N..]);
                    }
                    changed |= data.len() != before;
                    break;
                }
            }
            if changed && let Some(merged) = merged {
                for op in ops(&path, attr, merged) {
                    if let Ok(applied) = layer.apply(&op) {
                        out.extend(applied.changes);
                    }
                }
                layer.commit(MERGE);
                for s in &mut ours {
                    s.id = layer.last_own_op();
                }
            }
        }
    }
}
