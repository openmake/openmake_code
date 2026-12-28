//! 질문 하나를 둘러싼 것 — 증거를 기록하고 올리고, 서버의 지침을 받는다. OpenMake 연결에서만 한다.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use omk_agent::{AgentError, Event, Evidence, GuidanceSlot, Outcome};
use omk_bridge_conn::device_id::uuid_v4;
use omk_desk::front::{Around, During, Question};

use crate::agent_config::{self, Settings};
use crate::config::Config;
use crate::guidance::{Advisor, Watch};
use crate::link::Link;
use crate::upload::{Rest, Uploader};
use crate::{evidence, out};

pub(crate) struct Rounds {
    /// `~/.openmake`.
    dir: PathBuf,
    folder: String,
    /// 설정이 켰을 때만.
    evidence: Option<Evidence>,
    /// 증거를 올리도록 설정했을 때만.
    upload: Option<Arc<Uploader>>,
    /// 서버의 지침을 받도록 설정했을 때만.
    advisor: Option<Arc<Advisor>>,
}

impl Rounds {
    pub(crate) fn new(dir: &Path) -> Rounds {
        Rounds {
            dir: dir.to_owned(),
            folder: String::new(),
            evidence: None,
            upload: None,
            advisor: None,
        }
    }

    /// 증거를 올리는 것 — 창이 뜬 뒤에 올리기를 껐으면 `None` 이고, 한 번 알린다. 동의를 거두는 설정이라 질문마다 다시 읽는다.
    fn uploads(&self) -> Option<&Arc<Uploader>> {
        let u = self.upload.as_ref()?;
        match agent_config::load(&self.dir, &self.folder, &crate::agent::var) {
            Ok((s, _)) if s.rsi.upload => {}
            Ok((s, _)) => {
                evidence::forget_queues(&self.dir, s.told);
                u.stop();
            }
            // 껐는지 알 수 없다.
            Err(_) => u.stop(),
        }
        if !u.queue.turned_off() {
            return Some(u);
        }
        if u.untold() {
            out::err(
                "올리기를 껐거나 설정을 읽지 못해, 이 창에서는 증거를 더 올리지 않습니다. 다시 올리려면 창을 새로 띄우세요.",
            );
        }
        None
    }
}

impl Around for Rounds {
    /// 연결하지 못하고 끝나도 끈 것이 남는다.
    fn settled(&self, settings: &Settings) {
        if !settings.rsi.upload {
            evidence::forget_queues(&self.dir, settings.told);
        }
    }

    fn open(&mut self, folder: &str, settings: &Settings, link: &Link) -> Result<(), String> {
        folder.clone_into(&mut self.folder);
        match link {
            Link::OpenMake(cfg) => {
                (self.evidence, self.upload) = open_evidence(&self.dir, folder, settings, cfg);
                if settings.rsi.inject {
                    out::err(
                        "설정에 따라 서버의 지침을 받아 참고로 씁니다(도구 권한과 확인은 그대로).",
                    );
                    self.advisor = Some(Arc::new(Advisor::new(&self.dir, cfg)?));
                }
            }
            Link::Direct(_) => {
                if settings.rsi.record || settings.rsi.upload || settings.rsi.inject {
                    // 올리기를 껐으면 `settled` 가 대기열을 비웠다.
                    let kept = if settings.rsi.upload {
                        "설정과 대기열은"
                    } else {
                        "설정은"
                    };
                    out::err(&format!(
                        "직접 연결에서는 증거를 기록하거나 올리지 않고 서버 지침을 받지 않습니다({kept} 그대로입니다)."
                    ));
                }
            }
        }
        Ok(())
    }

    fn guidance(&self) -> GuidanceSlot {
        self.advisor.as_ref().map(|a| a.slot()).unwrap_or_default()
    }

    fn begin<'a>(
        &'a self,
        q: Question<'a>,
    ) -> Pin<Box<dyn Future<Output = Box<dyn During + 'a>> + 'a>> {
        Box::pin(async move {
            // 지침을 기다리는 동안도 이 질문이 도는 시간이다.
            let asked = self.evidence.as_ref().map(|e| {
                // 저장하지 않는 대화는 이번 질문뿐이다.
                let id = q.session.map(str::to_owned);
                let id = id.or_else(|| uuid_v4().ok()).unwrap_or_default();
                e.asked(q.opts, &id, q.nth, q.began)
            });
            if let Some(u) = self.uploads() {
                u.start(q.began);
            }
            let watch = match &self.advisor {
                Some(a) => Some(a.ready(q.opts.access.agent_id(), &q.opts.model).await),
                None => None,
            };
            let round = Round {
                asked,
                advisor: self.advisor.as_deref(),
                _watch: watch,
            };
            Box::new(round) as Box<dyn During + 'a>
        })
    }

    fn finish(&self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async {
            if let Some(u) = &self.upload {
                u.finish().await;
            }
        })
    }
}

struct Round<'a> {
    /// 도중에 버려지면 중단으로 남는다.
    asked: Option<omk_agent::Asked<'a>>,
    advisor: Option<&'a Advisor>,
    _watch: Option<Watch>,
}

impl During for Round<'_> {
    fn see(&mut self, e: &Event<'_>, close_line: &mut dyn FnMut()) {
        if let (Event::Guided(g), Some(a)) = (e, self.advisor) {
            close_line();
            a.tell(g);
        }
        if let Some(a) = &mut self.asked {
            a.see(e);
        }
    }

    fn end(&mut self, done: &Result<Outcome, AgentError>) {
        if let Some(a) = self.asked.take() {
            a.end(done);
        }
    }
}

/// 증거 기록을 연다 — 열지 못해도 알리고 계속한다.
fn open_evidence(
    base: &Path,
    folder: &str,
    settings: &Settings,
    cfg: &Config,
) -> (Option<Evidence>, Option<Arc<Uploader>>) {
    let rsi = settings.rsi;
    if !rsi.record {
        return (None, None);
    }
    match evidence::open(base, folder, rsi.upload.then_some(cfg)) {
        Ok((e, upload)) => {
            let what = "설정에 따라 실행 결과의 증거를 ~/.openmake/evidence 에 기록";
            let how = "(글과 경로는 넣지 않음).";
            out::err(&match upload.as_ref().map(|u| u.queue.rest()) {
                None => format!("{what}합니다{how}"),
                Some(None) => format!("{what}하고 서버에 올립니다{how}"),
                Some(Some(Rest::Refused)) => {
                    format!("{what}합니다{how} 서버가 받지 않아 올리기는 멈춰 두었습니다.")
                }
                Some(Some(Rest::NotCollecting)) => {
                    "웹에서 고지를 확인하지 않았거나 수집을 껐습니다. 증거를 기록하지도 올리지도 않으며, 하루 안에 다시 확인합니다."
                        .to_owned()
                }
            });
            (Some(e), upload)
        }
        Err(e) => {
            out::err(&format!("주의: 증거를 기록하지 않습니다 — {e}"));
            (None, None)
        }
    }
}
