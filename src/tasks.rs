use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use eframe::egui;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::operations::{self, Output, Reporter, Request};
use crate::security::Limits;

#[derive(Deserialize, Serialize)]
pub enum Message {
    Progress(Update),
    Result(Box<Result<Output, String>>),
}

#[derive(Default, Deserialize, Serialize)]
pub struct Update {
    pub file: String,
    pub bytes: u64,
    pub files: usize,
    pub total: Option<u64>,
}

pub struct Task {
    child: Child,
    control: ChildStdin,
    messages: mpsc::Receiver<Message>,
}

impl Task {
    pub fn start(request: &Request, limits: Limits, ctx: &egui::Context) -> Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg("--archive-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .spawn()
            .context("Не удалось запустить обработчик архива")?;
        let mut control = child
            .stdin
            .take()
            .context("Не удалось открыть канал команд")?;
        let output = child
            .stdout
            .take()
            .context("Не удалось открыть канал состояния")?;
        let request = Zeroizing::new(serde_json::to_vec(&(request, limits))?);
        control.write_all(request.as_slice())?;
        control.write_all(b"\n")?;
        let (sender, messages) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let message = match line.ok().and_then(|line| serde_json::from_str(&line).ok()) {
                    Some(message) => message,
                    None => break,
                };
                let finished = matches!(message, Message::Result(_));
                if sender.send(message).is_err() {
                    break;
                }
                ctx.request_repaint();
                if finished {
                    return;
                }
            }
            let _ = sender.send(Message::Result(Box::new(Err(
                "Обработчик архива завершился без результата".to_owned(),
            ))));
            ctx.request_repaint();
        });
        Ok(Self {
            child,
            control,
            messages,
        })
    }

    pub fn message(&self) -> Option<Message> {
        self.messages.try_recv().ok()
    }

    pub fn command(&mut self, value: &'static [u8]) -> Result<()> {
        self.control.write_all(value)?;
        Ok(())
    }

    pub fn finish(mut self) {
        thread::spawn(move || {
            let _ = self.child.wait();
        });
    }
}

pub fn worker() -> Result<()> {
    let mut input = BufReader::new(io::stdin());
    let mut line = Zeroizing::new(String::new());
    input.read_line(&mut line)?;
    let (request, limits): (Request, Limits) = serde_json::from_str(&line)?;
    drop(line);
    let control = Arc::new(AtomicU8::new(0));
    let control_thread = control.clone();
    thread::spawn(move || {
        for line in input.lines().map_while(Result::ok) {
            let value = match line.as_str() {
                "pause" => 1,
                "resume" => 0,
                "cancel" => 2,
                _ => continue,
            };
            control_thread.store(value, Ordering::Relaxed);
            if value == 2 {
                return;
            }
        }
        control_thread.store(2, Ordering::Relaxed);
    });
    let mut report = Worker {
        control,
        output: io::stdout().lock(),
        last: None,
    };
    let result =
        operations::run(&request, limits, &mut report).map_err(|error| format!("{error:#}"));
    report.send(Message::Result(Box::new(result)))?;
    Ok(())
}

struct Worker<'a> {
    control: Arc<AtomicU8>,
    output: io::StdoutLock<'a>,
    last: Option<Instant>,
}

impl Worker<'_> {
    fn send(&mut self, message: Message) -> Result<()> {
        serde_json::to_writer(&mut self.output, &message)?;
        self.output.write_all(b"\n")?;
        self.output.flush()?;
        Ok(())
    }
}

impl Reporter for Worker<'_> {
    fn check(&mut self) -> Result<()> {
        while self.control.load(Ordering::Relaxed) == 1 {
            thread::sleep(Duration::from_millis(35));
        }
        if self.control.load(Ordering::Relaxed) == 2 {
            bail!("Операция отменена");
        }
        Ok(())
    }

    fn progress(&mut self, file: &str, bytes: u64, files: usize, total: Option<u64>) -> Result<()> {
        self.check()?;
        if self
            .last
            .is_none_or(|last| last.elapsed() >= Duration::from_millis(125))
        {
            self.last = Some(Instant::now());
            self.send(Message::Progress(Update {
                file: file.to_owned(),
                bytes,
                files,
                total,
            }))?;
        }
        Ok(())
    }
}
