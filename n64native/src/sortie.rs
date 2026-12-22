//! Sortie son (cpal : WASAPI, CoreAudio, ALSA/PulseAudio selon la machine).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub struct AudioOut {
    _stream: cpal::Stream,
    queue: Arc<Mutex<VecDeque<f32>>>,
    rate: u32,
    channels: usize,
    phase: f64,
    last: [f32; 2],
}

impl AudioOut {
    pub fn open() -> Option<AudioOut> {
        let dev = cpal::default_host().default_output_device()?;
        let def = dev.default_output_config().ok()?;
        let rate = def.sample_rate();
        let channels = def.channels() as usize;
        let config = cpal::StreamConfig { channels: def.channels(), sample_rate: rate, buffer_size: cpal::BufferSize::Default };
        let queue: Arc<Mutex<VecDeque<f32>>> = Default::default();
        let q = queue.clone();
        let stream = dev
            .build_output_stream(
                config,
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    let mut q = q.lock().unwrap();
                    for v in out.iter_mut() {
                        *v = q.pop_front().unwrap_or(0.0);
                    }
                },
                |e| eprintln!("[son] {e}"),
                None,
            )
            .ok()?;
        stream.play().ok()?;
        Some(AudioOut { _stream: stream, queue, rate, channels, phase: 0.0, last: [0.0; 2] })
    }

    /// Ajoute des échantillons stéréo 16 bits produits par l'AI à `src_rate`, convertis pour le périphérique.
    pub fn push(&mut self, st: &[i16], src_rate: u32) {
        let step = src_rate.max(1) as f64 / self.rate as f64;
        let mut q = self.queue.lock().unwrap();
        // Au-delà de 150 ms d'avance on jette : la latence reste courte si le jeu prend de l'avance.
        let max = self.rate as usize * self.channels * 15 / 100;
        let n = st.len() / 2;
        let f = |v: i16| v as f32 / 32768.0;
        while self.phase < n as f64 {
            let i = self.phase as usize;
            let t = (self.phase - i as f64) as f32;
            let a = if i == 0 { self.last } else { [f(st[i * 2 - 2]), f(st[i * 2 - 1])] };
            let b = [f(st[i * 2]), f(st[i * 2 + 1])];
            if q.len() < max {
                for c in 0..self.channels {
                    q.push_back(match c {
                        0 => a[0] + (b[0] - a[0]) * t,
                        1 => a[1] + (b[1] - a[1]) * t,
                        _ => 0.0,
                    });
                }
            }
            self.phase += step;
        }
        self.phase -= n as f64;
        if n > 0 {
            self.last = [f(st[n * 2 - 2]), f(st[n * 2 - 1])];
        }
    }
}
