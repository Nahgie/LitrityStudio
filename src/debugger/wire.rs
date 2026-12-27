//! Shared, strictly bounded protocol for local launches and attached sessions.
use super::{Event, Frame, Local, local_value};
use serde_json::Value;

#[derive(Debug)]
pub struct Pause {
    pub frames: Vec<Frame>,
    pub task: usize,
    pub threads: Vec<(usize, usize)>,
    pub threads_limited: bool,
    pub error: Option<String>,
    pub limited: bool,
}

#[derive(Debug, PartialEq)]
pub struct Inspection {
    pub request: usize,
    pub value: Result<Local, String>,
    pub children: Vec<Local>,
    pub limited: bool,
}

fn number(input: &Value) -> Option<usize> {
    usize::try_from(input.as_u64()?).ok()
}

fn local(row: &Value, count: usize) -> Option<Local> {
    let [name, kind, value] = row.as_array()?.as_slice() else {
        return None;
    };
    let kind = kind.as_str()?;
    Some(Local {
        name: name.as_str()?.to_owned(),
        kind: kind.to_owned(),
        value: local_value(kind, value.as_str()?),
        count,
    })
}

fn frames(data: &Value) -> Option<Vec<Frame>> {
    let mut frames = Vec::new();
    for item in data.get("frames")?.as_array()? {
        let file = item.get("file")?.as_str()?;
        let line = number(&item["line"])?;
        if line == 0
            || line > u32::MAX as usize
            || file.is_empty()
            || file.contains(['\0', '\n', '\r'])
        {
            return None;
        }
        let rows = item.get("locals")?.as_array()?;
        let counts = item.get("counts");
        if let Some(counts) = counts
            && counts.as_array()?.len() != rows.len()
        {
            return None;
        }
        let mut locals = Vec::with_capacity(rows.len());
        for (i, row) in rows.iter().enumerate() {
            let count = match counts {
                Some(counts) => number(&counts[i])?,
                None => 0,
            };
            locals.push(local(row, count)?);
        }
        frames.push(Frame {
            path: file.into(),
            line,
            function: item.get("name")?.as_str()?.to_owned(),
            locals,
        });
    }
    (!frames.is_empty()).then_some(frames)
}

pub(super) fn event(json: &[u8]) -> Option<Event> {
    let data: Value = serde_json::from_slice(json).ok()?;
    if data["stdin"] == true && data.as_object()?.len() == 1 {
        return Some(Event::ReadInput);
    }
    let limited = data["limited"].as_bool().unwrap_or(false);
    if let Some(id) = data.get("evaluation") {
        let request = number(id)?;
        let mut children = Vec::new();
        let value = if let Some(error) = data.get("error") {
            Err(error.as_str()?.to_owned())
        } else {
            let value = local(&data["value"], number(&data["count"])?)?;
            let page = data.get("children")?.as_array()?;
            if page.len() > 32 || page.len() > value.count {
                return None;
            }
            for row in page {
                let [child, size] = row.as_array()?.as_slice() else {
                    return None;
                };
                children.push(local(child, number(size)?)?);
            }
            Ok(value)
        };
        return Some(Event::Evaluated(Inspection {
            request,
            value,
            children,
            limited,
        }));
    }
    let frames = frames(&data)?;
    if let Some(id) = data.get("selected") {
        return Some(Event::Selected(number(id)?, frames, limited));
    }
    let task = number(&data["task"]).unwrap_or(1);
    let threads_limited = data["threadsLimited"].as_bool().unwrap_or(false);
    let mut threads = Vec::new();
    if let Some(rows) = data.get("threads") {
        for row in rows.as_array()? {
            let [id, worker] = row.as_array()?.as_slice() else {
                return None;
            };
            let id = number(id)?;
            let worker = number(worker)?;
            if id == 0 || worker == 0 {
                return None;
            }
            threads.push((id, worker));
        }
        threads.sort_unstable();
        if !threads.iter().any(|t| t.0 == task) || threads.windows(2).any(|t| t[0].0 == t[1].0) {
            return None;
        }
    } else {
        threads.push((task, 1));
    }
    let error = data["error"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(Event::Paused(Pause {
        frames,
        task,
        threads,
        threads_limited,
        error,
        limited,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_inconsistent_packets() {
        let sample = r#"{"threads":[[2,4]],"task":2,"frames":[{"file":"main.lits","line":2,"name":"f","locals":[["items","i32[]","[3]"]],"counts":[3]}]}"#;
        let Some(Event::Paused(p)) = event(sample.as_bytes()) else {
            panic!()
        };
        assert_eq!(p.frames[0].locals[0].count, 3);
        assert!(!p.threads_limited);
        let clipped = sample.replacen('{', r#"{"threadsLimited":true,"#, 1);
        let Some(Event::Paused(p)) = event(clipped.as_bytes()) else {
            panic!()
        };
        assert!(p.threads_limited && !p.limited);
        assert!(event(sample.replace("[3]}", "[]}").as_bytes()).is_none());
        assert!(event(sample.replace("[2,4]", "[3,4]").as_bytes()).is_none());
        assert!(
            event(br#"{"evaluation":1,"count":2,"value":["a","b","c"],"children":[null]}"#)
                .is_none()
        );
    }
}
