#!/usr/bin/env python3
"""Dev-only: a large synthetic music library, for performance checks (M8).

    python3 -I tools/big_library.py music <out_dir> [tracks=20000] [seed=1]
    python3 -I tools/big_library.py history <data_dir> [plays=140000] [seed=1]

`music` writes one flat folder (like a real flat library) of short files with real tags: about
11 tracks an album, 1 artist for every 13 tracks, some featured artists, compilations and
two-disc albums, names with accents and other scripts, genres and years. Formats: MP3 55%,
FLAC 35%, M4A 10%. Each album has its own 800x800 cover (embedded in every track; 1 album in
10 has none). Every file's audio is different noise, so each has its own audio identity.
It takes about two minutes on 16 cores (ffmpeg, in parallel) and about 3 GB.

`history` adds plays (over five years, a few tracks played far more than most, some skips)
and likes (1 track in 25) to a profile that has scanned that folder: the profile's own
database, never a real one. Run it with Vinile closed.
"""
import os
import random
import sqlite3
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor

SYL = ["ka", "lo", "mi", "ra", "ven", "tor", "sa", "el", "an", "dre", "mo", "ni", "qu", "ba", "zel", "fi", "or",
       "us", "ta", "le", "on", "ri", "da", "vo", "chi", "ne", "su", "ga", "pe", "ly", "ste", "ar", "ex", "ho", "ju"]
WORDS = ["Night", "Blue", "River", "Ghost", "Summer", "Glass", "Echo", "Gold", "Wire", "Dream", "Fire", "Rain",
         "Silver", "Machine", "Garden", "Heart", "Static", "Ocean", "Paper", "Velvet", "Shadow", "Light", "Stone",
         "Wild", "Electric", "Moon", "Desert", "Signal", "Honey", "Winter", "Orbit", "Mirror", "Dust", "Neon"]
FOREIGN = ["Été", "Mañana", "Ölüm", "Corazón", "Søndag", "Café", "Žena", "Ночь", "Город", "夜明け", "東京", "사랑",
           "Ελπίδα", "Brücke", "Pájaro", "Smörgås", "Łódź", "Água"]
GENRES = ["Rock", "Pop", "Jazz", "Electronic", "Hip-Hop", "Folk", "Classical", "Ambient", "Soul", "Funk", "Metal",
          "Punk", "Indie Rock", "Shoegaze", "Post-Punk", "House", "Techno", "Bossa Nova", "MPB", "Reggae", "Blues",
          "Country", "R&B", "Experimental", "Dream Pop", "Krautrock", "Psychedelic Rock", "Synth-pop", "Trip Hop",
          "Drum and Bass", "Afrobeat", "Salsa", "Tango", "Flamenco", "Bolero", "Soundtrack", "Lo-fi", "Garage Rock"]


def name(r, words=2):
    parts = []
    for _ in range(words):
        x = r.random()
        if x < 0.45:
            parts.append(r.choice(WORDS))
        elif x < 0.55:
            parts.append(r.choice(FOREIGN))
        else:
            parts.append("".join(r.choice(SYL) for _ in range(r.randint(2, 3))).capitalize())
    return " ".join(parts)


def run(cmd):
    p = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if p.returncode != 0:
        raise RuntimeError(f"{' '.join(cmd[:6])}…: {p.stderr.decode(errors='replace')[-400:]}")


def music(out, tracks=20000, seed=1):
    r = random.Random(seed)
    os.makedirs(out, exist_ok=True)
    covers = os.path.join(out, ".covers")  # hidden: a scan skips it
    os.makedirs(covers, exist_ok=True)
    artists = [name(r, r.choice([1, 2, 2, 3])) for _ in range(max(1, tracks // 13))]
    albums, n = [], 0
    while n < tracks:
        size = max(1, min(24, int(r.gauss(11, 4))))
        size = min(size, tracks - n)
        various = r.random() < 0.05
        albums.append({
            "artist": "Various Artists" if various else r.choice(artists),
            "various": various,
            "title": name(r, r.choice([1, 2, 2, 3])),
            "year": r.randint(1955, 2026),
            "genre": "; ".join(r.sample(GENRES, r.choice([1, 1, 1, 2]))),
            "ext": r.choices(["mp3", "flac", "m4a"], [55, 35, 10])[0],
            "discs": 2 if size >= 14 and r.random() < 0.2 else 1,
            "size": size,
            "cover": r.random() >= 0.1,
        })
        n += size
    print(f"{len(albums)} albums by {len(artists)} artists, {tracks} tracks")

    def cover(i):
        path = os.path.join(covers, f"{i}.jpg")
        if not os.path.exists(path):
            run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"gradients=s=800x800:seed={i + 1}:n=4",
                 "-vf", "noise=alls=9:allf=t", "-frames:v", "1", "-q:v", "5", path])
        return path

    jobs, used = [], set()
    for ai, a in enumerate(albums):
        per_disc = (a["size"] + a["discs"] - 1) // a["discs"]
        for t in range(a["size"]):
            disc, no = t // per_disc + 1, t % per_disc + 1
            artist = r.choice(artists) if a["various"] else a["artist"]
            if r.random() < 0.08:
                artist += f" feat. {r.choice(artists)}"
            title = name(r, r.choice([1, 2, 2, 3, 4]))
            base = f"{artist.split(' feat. ')[0]} - {title}".replace("/", "-")
            file, k = f"{base}.{a['ext']}", 2
            while file.lower() in used:
                file, k = f"{base} ({k}).{a['ext']}", k + 1
            used.add(file.lower())
            jobs.append((len(jobs), ai, a, artist, title, disc, no, per_disc, file))

    def make(job):
        i, ai, a, artist, title, disc, no, per_disc, file = job
        path = os.path.join(out, file)
        if os.path.exists(path):
            return
        tmp = os.path.join(out, f".part-{i}.{a['ext']}")
        cmd = ["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i",
               f"anoisesrc=d={1.0 + (i % 5) * 0.25}:c=pink:seed={i + 1}:a=0.02,aformat=channel_layouts=stereo"]
        if a["cover"]:
            cmd += ["-i", cover(ai), "-map", "0:a", "-map", "1:v", "-c:v", "copy", "-disposition:v", "attached_pic"]
        cmd += {"mp3": ["-c:a", "libmp3lame", "-b:a", "128k", "-id3v2_version", "3"],
                "flac": ["-c:a", "flac"],
                "m4a": ["-c:a", "aac", "-b:a", "128k"]}[a["ext"]]
        meta = {"title": title, "artist": artist, "album": a["title"], "album_artist": a["artist"],
                "track": f"{no}/{per_disc}", "date": str(a["year"]), "genre": a["genre"]}
        if a["discs"] > 1:
            meta["disc"] = f"{disc}/{a['discs']}"
        for k, v in meta.items():
            cmd += ["-metadata", f"{k}={v}"]
        run(cmd + [tmp])
        os.rename(tmp, path)

    t = time.time()
    with ThreadPoolExecutor(os.cpu_count() or 4) as ex:
        list(ex.map(cover, [i for i, a in enumerate(albums) if a["cover"]]))
        done = 0
        for _ in ex.map(make, jobs):
            done += 1
            if done % 2000 == 0:
                print(f"  {done} files, {time.time() - t:.0f} s", flush=True)
    print(f"done in {time.time() - t:.0f} s")


def history(data, plays=140000, seed=1):
    r = random.Random(seed)
    c = sqlite3.connect(os.path.join(data, "data", "library.db"))
    album = dict(c.execute("SELECT id, album_id FROM tracks WHERE missing_since IS NULL ORDER BY id"))
    ids = list(album)
    if not ids:
        sys.exit("no tracks: scan the folder with this profile first")
    if c.execute("SELECT COUNT(*) FROM play_events").fetchone()[0]:
        sys.exit("this profile already has plays")
    # A few tracks far more played than most (Zipf-like), over the last five years.
    r.shuffle(ids)
    weights = [1 / (k + 1) ** 0.9 for k in range(len(ids))]
    now = int(time.time() * 1000)
    rows = []
    for tid in r.choices(ids, weights, k=plays):
        skipped = r.random() < 0.12
        dur = r.randint(150, 420) * 1000
        heard = r.randint(3000, 25000) if skipped else dur
        context = f"album:{album[tid]}" if album[tid] and r.random() < 0.6 else "library:tracks"
        rows.append((tid, now - r.randint(0, 5 * 365 * 86400) * 1000, heard, dur, context,
                     "next" if skipped else "finished", 0 if skipped else 1, 1 if skipped else 0))
    rows.sort(key=lambda row: row[1])  # in time order, as Vinile records them
    c.executemany("INSERT INTO play_events(track_id, started_at, ms_played, duration_ms, context, end_reason, counted, skipped)"
                  " VALUES (?, ?, ?, ?, ?, ?, ?, ?)", rows)
    liked = r.sample(ids, len(ids) // 25)
    c.executemany("INSERT OR IGNORE INTO likes(track_id, liked_at) VALUES (?, ?)",
                  [(t, now - r.randint(0, 3 * 365 * 86400) * 1000) for t in liked])
    c.commit()
    print(f"{plays} plays and {len(liked)} likes over {len(ids)} tracks")


if __name__ == "__main__":
    if len(sys.argv) < 3 or sys.argv[1] not in ("music", "history"):
        sys.exit(__doc__)
    args = [int(a) for a in sys.argv[3:]]
    (music if sys.argv[1] == "music" else history)(sys.argv[2], *args)
