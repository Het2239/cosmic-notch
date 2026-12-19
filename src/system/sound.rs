//! Volume and output device, through PipeWire's PulseAudio interface
//! (`pactl`): JSON for state, `pactl subscribe` for changes.

use serde_json::Value;
use tokio::io::AsyncBufReadExt;
use tokio::process::Command;

use super::Update;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub outputs: Vec<Output>,
    /// `name` of the default output.
    pub default: String,
    /// Default output's volume, percent (can exceed 100).
    pub volume: u32,
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub name: String,
    pub label: String,
}

async fn pactl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("pactl").args(args).output().await.map_err(|e| format!("pactl: {e}"))?;
    if !out.status.success() {
        return Err(format!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub async fn read() -> Result<State, String> {
    let sinks = pactl(&["-f", "json", "list", "sinks"]).await?;
    let default = pactl(&["get-default-sink"]).await?.trim().to_owned();
    Ok(parse(&sinks, &default))
}

fn parse(sinks_json: &str, default: &str) -> State {
    let v: Value = serde_json::from_str(sinks_json).unwrap_or(Value::Null);
    let mut st = State { default: default.to_owned(), ..Default::default() };
    for s in v.as_array().into_iter().flatten() {
        let name = s["name"].as_str().unwrap_or_default().to_owned();
        let label = s["description"].as_str().unwrap_or(&name).to_owned();
        if name == default {
            st.muted = s["mute"].as_bool().unwrap_or(false);
            // Average of the channels, e.g. "90%".
            let chans: Vec<u32> = s["volume"]
                .as_object()
                .into_iter()
                .flat_map(|o| o.values())
                .filter_map(|c| c["value_percent"].as_str()?.trim_end_matches('%').parse().ok())
                .collect();
            st.volume = if chans.is_empty() { 0 } else { chans.iter().sum::<u32>() / chans.len() as u32 };
        }
        st.outputs.push(Output { name, label });
    }
    st
}

/// Sends the state now and after every change, until the channel closes.
pub async fn watch(tx: async_channel::Sender<Update>) {
    let mut cmd = Command::new("pactl");
    cmd.arg("subscribe").stdout(std::process::Stdio::piped()).kill_on_drop(true);
    // SAFETY: die_with_notch only calls prctl.
    unsafe { cmd.pre_exec(crate::ui::die_with_notch) };
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(Update::Error(format!("sound: {e}"))).await;
            return;
        }
    };
    let mut lines = tokio::io::BufReader::new(child.stdout.take().expect("piped")).lines();
    let send = |st| tx.send(Update::Sound(st));
    if let Ok(st) = read().await
        && send(st).await.is_err()
    {
        return;
    }
    // Lines look like "Event 'change' on sink #59"; react to sinks and the
    // server (default output changed), in bursts.
    while let Ok(Some(line)) = lines.next_line().await {
        if !(line.contains(" sink ") || line.contains("server")) {
            continue;
        }
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        if let Ok(st) = read().await
            && send(st).await.is_err()
        {
            return;
        }
    }
}

pub async fn set_volume(percent: u32) -> Result<(), String> {
    pactl(&["set-sink-volume", "@DEFAULT_SINK@", &format!("{}%", percent.min(150))]).await.map(drop)
}

pub async fn set_muted(muted: bool) -> Result<(), String> {
    pactl(&["set-sink-mute", "@DEFAULT_SINK@", if muted { "1" } else { "0" }]).await.map(drop)
}

pub async fn set_output(name: &str) -> Result<(), String> {
    pactl(&["set-default-sink", name]).await.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pactl_json() {
        let json = r#"[{"name":"a","description":"Speakers","mute":false,
            "volume":{"front-left":{"value_percent":"90%"},"front-right":{"value_percent":"80%"}}},
            {"name":"b","description":"Headset","mute":true,"volume":{"mono":{"value_percent":"40%"}}}]"#;
        let st = parse(json, "a");
        assert_eq!(st.volume, 85);
        assert!(!st.muted);
        assert_eq!(st.outputs.len(), 2);
        assert_eq!(st.outputs[1].label, "Headset");
        let st = parse(json, "b");
        assert_eq!((st.volume, st.muted), (40, true));
    }
}
