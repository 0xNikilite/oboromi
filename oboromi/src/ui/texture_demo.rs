use super::rgba_to_png_data_url;

const WIDTH: u32 = 128;
const HEIGHT: u32 = 96;

fn default_test_pattern() -> Vec<u8> {
    let mut rgba = vec![0_u8; (WIDTH * HEIGHT * 4) as usize];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let idx = ((y * WIDTH + x) * 4) as usize;
            let cx = x as i32 - (WIDTH as i32 / 2);
            let cy = y as i32 - (HEIGHT as i32 / 2);
            let dist2 = cx * cx + cy * cy;
            if dist2 < 28 * 28 && dist2 > 16 * 16 {
                // Oboromi accent ring
                rgba[idx] = 0x81;
                rgba[idx + 1] = 0xbb;
                rgba[idx + 2] = 0xd0;
                rgba[idx + 3] = 0xff;
            } else {
                // Smooth gradient + subtle checkerboard
                let checker = ((x / 8) ^ (y / 8)) & 1;
                let base_r = 0x22 + ((x * 48) / WIDTH) as u8;
                let base_g = 0x34 + ((y * 48) / HEIGHT) as u8;
                let base_b = 0x4b + (checker as u8) * 18;
                rgba[idx] = base_r;
                rgba[idx + 1] = base_g;
                rgba[idx + 2] = base_b;
                rgba[idx + 3] = 0xff;
            }
        }
    }
    rgba
}

pub struct TextureDemoBackend {
    source_rgba: Vec<u8>,
    tiled_rgba: Option<Vec<u8>>,
    source_url: String,
    result_url: String,
    result_title: String,
    status: String,
    step_label: String,
}

impl Default for TextureDemoBackend {
    fn default() -> Self {
        let source_rgba = default_test_pattern();
        let source_url = rgba_to_png_data_url(&source_rgba, WIDTH, HEIGHT);
        Self {
            source_rgba,
            tiled_rgba: None,
            source_url,
            result_url: String::new(),
            result_title: "GPU memory".to_string(),
            status: "128 × 96 RGBA8888 texture ready. Click Upload texture to run a synthetic C7B5 block-linear upload.".to_string(),
            step_label: "Upload texture".to_string(),
        }
    }
}

#[qtbridge::qobject(Singleton)]
impl TextureDemoBackend {
    qproperty!("sourceUrl", Member = source_url, Notify = changed);
    qproperty!("resultUrl", Member = result_url, Notify = changed);
    qproperty!("resultTitle", Member = result_title, Notify = changed);
    qproperty!("status", Member = status, Notify = changed);
    qproperty!("stepLabel", Member = step_label, Notify = changed);

    #[qsignal]
    fn changed(&mut self);

    #[qslot]
    fn reset(&mut self) {
        self.tiled_rgba = None;
        self.result_url.clear();
        self.result_title = "GPU memory".to_string();
        self.status = "128 × 96 RGBA8888 texture ready. Click Upload texture to run a synthetic C7B5 block-linear upload.".to_string();
        self.step_label = "Upload texture".to_string();
        self.changed();
    }

    #[qslot]
    fn step(&mut self) {
        let upload = self.tiled_rgba.is_none();
        let input = match &self.tiled_rgba {
            None => self.source_rgba.as_slice(),
            Some(tiled) => tiled.as_slice(),
        };
        let Some(output) = oboromi::gpu::texture_demo::transfer(input, WIDTH, HEIGHT, upload) else {
            self.status = "The copy engine rejected this transfer.".to_string();
            self.changed();
            return;
        };
        self.result_url = rgba_to_png_data_url(&output, WIDTH, HEIGHT);
        if upload {
            self.tiled_rgba = Some(output);
            self.result_title = "GPU memory · raw order".to_string();
            self.status = "These are the uploaded bytes drawn in order. Read them back to put the pixels into rows again.".to_string();
            self.step_label = "Read back texture".to_string();
        } else {
            self.result_title = "Readback image".to_string();
            let matched = output == self.source_rgba;
            self.status = if matched {
                "All 12,288 pixels match the source, including their alpha values.".to_string()
            } else {
                "The readback differs from the source.".to_string()
            };
            self.tiled_rgba = None;
            self.step_label = "Upload again".to_string();
        }
        self.changed();
    }
}
