# Bundled HRTF `.sofa` Datasets & Attribution

These SOFA files are mirrored from [`hoene/libmysofa`](https://github.com/hoene/libmysofa) (BSD-3-Clause) and originate from open academic HRTF research databases:

1. **`ku100_thk.sofa`** — TH Köln (FH Köln) Spherical Far-Field HRIR Compilation of the Neumann KU100 Dummy Head (`FHK_HRIR_L2354.sofa`, Benjamin Bernschütz, 2013). Open research dataset (CC BY-SA 3.0).
2. **`mit_kemar_normal.sofa`** — MIT Media Lab KEMAR Dummy-Head Microphone Measurements (Bill Gardner & Keith Martin, MIT Media Lab, 1994). Open research dataset.
3. **`ircam_listen_1002.sofa`** — IRCAM LISTEN HRTF Database (Subject 1002). Open research dataset (IRCAM / AKG).
4. **`sadie_h20.sofa`** — SADIE II Database (Subject H20 Human Head, 256-tap FIR SOFA), Audio Lab, University of York. Open research dataset (CC BY 4.0).

## Adding Custom `.sofa` Profiles

Drop any AES69 `.sofa` file into `~/.config/spatialpods/hrtf/` on your Steam Deck, Steam Machine, or Linux PC. SpatialPods automatically discovers custom `.sofa` files and lists them in the Decky Quick Access Menu.
