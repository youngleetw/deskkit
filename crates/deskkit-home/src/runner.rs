//! 一台裝置的工作：輪詢、寫入與確認。在短暫的工作執行緒上執行，做完交回引擎。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::addr::Reach;
use crate::builtin;
use crate::client::{Client, Error};
use crate::controls::{Control, ControlType, Target, controls, device_kind, parse_key};
use crate::legacy::{self, Profile};
use crate::miot::{self, Prop, PropResult};
use crate::spec::{self, Spec, same_number};
use crate::state::Link;
use crate::store::Device;

/// 讀不到的項目隔多久再試：沒有回覆的項目每試一次要等好幾秒。
const DEAD_RETRY: Duration = Duration::from_secs(300);
/// 主電源隔多久再試。
const DEAD_RETRY_POWER: Duration = Duration::from_secs(60);
/// 寫入後多久回讀（燈光漸變約半秒）；沒有變化時再等一次。
const CONFIRM_AFTER: [Duration; 2] = [Duration::from_millis(600), Duration::from_millis(1200)];

/// 要對裝置做的事。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Op {
    /// 重新讀取
    Poll,
    /// 開關主電源
    Power(bool),
    /// 寫入一個控制項（卡片送來的文字）
    Set(Prop, Text),
    /// 執行動作
    Run(u32, u32),
    /// 掃描時在別的位址看到同一台：以金鑰確認後才改用新位址
    Move(SocketAddrV4),
}

/// 尚未檢查的值。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Text {
    /// 卡片送來的文字
    Raw(String),
    /// 場景存下來的值
    Value(Value),
}

/// 一台裝置在引擎裡的執行狀態。
pub(crate) struct Runner {
    pub device: Device,
    pub link: Link,
    pub seen: u64,
    /// 只有內建的基本功能
    pub basic: bool,
    reach: Reach,
    specs_dir: PathBuf,
    spec: Spec,
    controls: Vec<Control>,
    legacy: bool,
    values: BTreeMap<Prop, Value>,
    /// 和其他項目一起讀會失敗、單獨讀才成功
    solo: BTreeSet<Prop>,
    /// 單獨讀也失敗，暫時跳過
    dead: HashMap<Prop, Instant>,
}

impl Runner {
    pub fn new(device: Device, reach: Reach, specs_dir: PathBuf) -> Self {
        let link = if device.token.is_some() {
            Link::Checking
        } else {
            Link::TokenInvalid
        };
        let mut runner = Self {
            device,
            link,
            seen: 0,
            basic: false,
            reach,
            specs_dir,
            spec: builtin::for_model("", false).spec,
            controls: Vec::new(),
            legacy: false,
            values: BTreeMap::new(),
            solo: BTreeSet::new(),
            dead: HashMap::new(),
        };
        runner.load_spec();
        runner
    }

    /// 依型號重新選擇規格：下載過的優先，否則用內建的。
    pub fn load_spec(&mut self) {
        let model = &self.device.model;
        let cached = (!builtin::unsupported(model))
            .then(|| spec::cached(&self.specs_dir, model))
            .flatten();
        if let Some(spec) = cached {
            self.spec = spec;
            self.basic = false;
        } else {
            let built = builtin::for_model(model, self.legacy);
            self.spec = built.spec;
            self.basic = !built.complete;
        }
        self.controls = controls(&self.spec);
        self.dead.clear();
    }

    pub fn kind(&self) -> &'static str {
        device_kind(&self.spec)
    }

    pub fn power_prop(&self) -> Option<Prop> {
        self.spec.power()
    }

    pub fn power(&self) -> Option<bool> {
        self.values.get(&self.spec.power()?)?.as_bool()
    }

    /// 目前的控制項；讀不到的項目不列出。
    pub fn shown_controls(&self) -> Vec<Control> {
        self.controls
            .iter()
            .filter_map(|c| match parse_key(&c.key)? {
                Target::Action(..) => Some(c.clone()),
                Target::Prop(p) if self.dead.contains_key(&p) => None,
                Target::Prop(p) => Some(Control {
                    value: self.values.get(&p).cloned().unwrap_or(Value::Null),
                    ..c.clone()
                }),
            })
            .collect()
    }

    /// 場景要記下的內容：主電源，以及開著時的可調整項目。
    pub fn scene_steps(&self) -> Vec<(String, Value)> {
        let Some((power, on)) = self.spec.power().zip(self.power()) else {
            return Vec::new();
        };
        let mut steps = vec![(power.to_string(), Value::Bool(on))];
        if on {
            steps.extend(
                self.shown_controls()
                    .into_iter()
                    .filter(|c| matches!(c.kind, ControlType::Range | ControlType::Choice))
                    .filter(|c| !c.value.is_null())
                    .map(|c| (c.key, c.value)),
            );
        }
        steps
    }

    /// 執行一項工作。輪詢失敗只改變連線狀態；指令失敗時回傳原因。
    pub fn run(&mut self, op: &Op) -> Result<(), String> {
        let Some(token) = self.device.token.clone() else {
            self.link = Link::TokenInvalid;
            return Err(Error::BadToken.to_string());
        };
        let mut client = Client::new(self.reach, self.device.addr, token, Some(self.device.did));
        let result = match op {
            Op::Poll => self.poll(&mut client),
            Op::Power(on) => match self.spec.power() {
                Some(p) => self.write(&mut client, p, &Text::Value((*on).into())),
                None => Err(Error::Protocol("這台裝置不能從這裡開關")),
            },
            Op::Set(p, value) => self.write(&mut client, *p, value),
            Op::Run(siid, aiid) => self.act(&mut client, *siid, *aiid),
            Op::Move(addr) => {
                self.relocate(*addr);
                return Ok(());
            }
        };
        // 指令沒有回覆時不能斷定金鑰失效；輪詢會用其他方法再確認
        match &result {
            Ok(()) | Err(Error::Rpc { .. }) => self.link = Link::Online,
            Err(Error::Offline | Error::WrongDevice | Error::Io(_) | Error::NotAllowed) => {
                self.link = Link::Offline;
            }
            Err(Error::BadToken) => self.link = Link::TokenInvalid,
            Err(Error::NoReply | Error::Protocol(_)) => {}
        }
        if self.link == Link::Online {
            self.seen = now_ms();
        }
        match (op, result) {
            (Op::Poll, _) | (_, Ok(())) => Ok(()),
            (_, Err(e)) => Err(e.to_string()),
        }
    }

    fn relocate(&mut self, addr: SocketAddrV4) {
        let Some(token) = self.device.token.clone() else {
            return;
        };
        let mut client = Client::new(self.reach, addr, token, Some(self.device.did));
        if client.identify().is_ok() {
            self.device.addr = addr;
            self.link = Link::Checking;
        }
    }

    fn act(&mut self, c: &mut Client, siid: u32, aiid: u32) -> Result<(), Error> {
        let key = format!("a{siid}.{aiid}");
        if !self.controls.iter().any(|c| c.key == key) {
            return Err(Error::Protocol("這台裝置沒有這個功能"));
        }
        miot::action(c, siid, aiid)
    }

    /// 只能寫入主電源與列出來的控制項。
    fn writable(&self, p: Prop) -> bool {
        let key = p.to_string();
        self.spec.power() == Some(p)
            || self.controls.iter().any(|c| {
                c.key == key && !matches!(c.kind, ControlType::Value | ControlType::Action)
            })
    }

    fn write(&mut self, c: &mut Client, p: Prop, value: &Text) -> Result<(), Error> {
        let property = self.spec.property(p).filter(|_| self.writable(p));
        let property = property.ok_or(Error::Protocol("這台裝置沒有這個功能"))?;
        // 內建規格的電源位址是猜的：沒有先讀到開或關時不寫入，以免改到別的項目
        let guessed = self.basic && self.spec.power() == Some(p);
        if guessed && self.power().is_none() {
            return Err(Error::Protocol("取得完整功能後才能開關"));
        }
        let value = match value {
            Text::Raw(text) => property.parse(text).map_err(Error::Protocol)?,
            Text::Value(value) => {
                property.check(value).map_err(Error::Protocol)?;
                value.clone()
            }
        };
        let before = self.values.get(&p).cloned();
        let profile = legacy::find(&self.device.model);
        if !self.legacy {
            match miot::set(c, p, &value) {
                Err(e) if profile.is_some() && legacy::is_unsupported(&e) => self.go_legacy(),
                done => done?,
            }
        }
        if let Some(profile) = profile.filter(|_| self.legacy) {
            profile.set(c, &self.spec, p, &value)?;
        }
        // 裝置接受不代表已經改變：回讀確認，畫面只顯示讀到的值
        for wait in CONFIRM_AFTER {
            std::thread::sleep(wait);
            let read = self.read(c, &[p])?;
            let now = read.into_iter().find(|(q, _)| *q == p);
            if let Some((_, Ok(now))) = now {
                self.dead.remove(&p);
                self.values.insert(p, now.clone());
                if same(&now, &value) {
                    return Ok(());
                }
            }
        }
        let after = self.values.get(&p);
        if after.is_some() && after == before.as_ref() {
            Err(Error::Protocol("裝置沒有改變"))
        } else {
            Ok(())
        }
    }

    fn go_legacy(&mut self) {
        self.legacy = true;
        if self.basic {
            self.load_spec();
        }
    }

    fn poll(&mut self, c: &mut Client) -> Result<(), Error> {
        if self.device.model.is_empty() {
            let model = c.identify()?;
            if !model.is_empty() {
                self.device.model = model;
                self.load_spec();
            }
        }
        let groups = self.groups();
        if groups.is_empty() {
            return c.identify().map(|_| ());
        }
        let mut alive = false;
        for group in groups {
            self.read_group(c, &group, alive)?;
            alive = true;
        }
        Ok(())
    }

    /// 哪些項目一起讀。主電源最重要，永遠單獨讀，不受其他項目拖累。
    fn groups(&mut self) -> Vec<Vec<Prop>> {
        let power = self.spec.power();
        self.dead.retain(|p, since| {
            let retry = if Some(*p) == power {
                DEAD_RETRY_POWER
            } else {
                DEAD_RETRY
            };
            since.elapsed() < retry
        });
        let listed = self
            .controls
            .iter()
            .filter_map(|c| match parse_key(&c.key) {
                Some(Target::Prop(p)) => Some(p),
                _ => None,
            });
        let wanted: Vec<Prop> = power
            .into_iter()
            .chain(listed)
            .filter(|p| !self.dead.contains_key(p))
            .collect();
        let (alone, together): (Vec<Prop>, Vec<Prop>) = wanted
            .into_iter()
            .partition(|p| Some(*p) == power || self.solo.contains(p));
        alone
            .into_iter()
            .map(|p| vec![p])
            .chain(together.chunks(miot::CHUNK).map(<[Prop]>::to_vec))
            .collect()
    }

    /// 讀一組項目。成功表示裝置有回應，但個別項目仍可能失敗。
    ///
    /// 部分韌體會因為一個項目讓整批失敗，所以失敗的項目逐一補讀。`alive` 表示這一輪已經收過回覆：
    /// 這時沒有回覆是項目的問題，不是裝置或金鑰的問題。
    fn read_group(&mut self, c: &mut Client, props: &[Prop], alive: bool) -> Result<(), Error> {
        if let [p] = props {
            return self.read_one(c, *p, alive);
        }
        let got = match self.read(c, props) {
            Ok(got) => got,
            Err(e) if self.legacy => return Err(e),
            Err(Error::Rpc { .. }) => Vec::new(),
            Err(Error::NoReply) => {
                if !alive {
                    c.identify()?;
                }
                Vec::new()
            }
            Err(e) => return Err(e),
        };
        let mut missing: Vec<Prop> = props.to_vec();
        for (p, result) in got {
            if let Ok(value) = result {
                missing.retain(|m| *m != p);
                self.values.insert(p, value);
            }
        }
        for p in missing {
            if self.legacy {
                self.dead.insert(p, Instant::now());
                continue;
            }
            self.read_one(c, p, true)?;
            if !self.dead.contains_key(&p) {
                self.solo.insert(p);
            }
        }
        Ok(())
    }

    fn read_one(&mut self, c: &mut Client, p: Prop, alive: bool) -> Result<(), Error> {
        let value = match self.read(c, &[p]) {
            Ok(got) => got.into_iter().next().and_then(|(_, r)| r.ok()),
            Err(e) if self.legacy => return Err(e),
            Err(Error::Rpc { .. }) => None,
            Err(Error::NoReply) => {
                if !alive {
                    c.identify()?;
                }
                None
            }
            Err(e) => return Err(e),
        };
        // 主電源必須是開關：內建規格猜錯位址時不顯示
        let value = value.filter(|v| {
            let bool_wanted = self.spec.property(p).is_some_and(|x| x.format == "bool");
            bool_wanted == v.is_boolean()
        });
        if let Some(value) = value {
            self.values.insert(p, value);
        } else {
            self.values.remove(&p);
            self.dead.insert(p, Instant::now());
        }
        Ok(())
    }

    fn read(&mut self, c: &mut Client, props: &[Prop]) -> Result<Vec<(Prop, PropResult)>, Error> {
        let Some(profile) = legacy::find(&self.device.model) else {
            return miot::get(c, props);
        };
        if self.legacy {
            return profile.get(c, &self.spec, props);
        }
        match miot::get(c, props) {
            Err(e) if legacy::is_unsupported(&e) || e == Error::NoReply => {
                self.try_legacy(profile, c, props).ok_or(e)
            }
            done => done,
        }
    }

    /// 只有舊協定真的成功才固定改用，避免一次掉包就誤判。
    fn try_legacy(
        &mut self,
        profile: Profile,
        c: &mut Client,
        props: &[Prop],
    ) -> Option<Vec<(Prop, PropResult)>> {
        let got = profile.get(c, &self.spec, props).ok()?;
        if got.is_empty() {
            return None;
        }
        self.go_legacy();
        Some(got)
    }
}

/// 裝置回報的值與要求的相同（整數與浮點數視為相同的數）。
fn same(a: &Value, b: &Value) -> bool {
    a == b
        || a.as_f64()
            .zip(b.as_f64())
            .is_some_and(|(a, b)| same_number(a, b))
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}
