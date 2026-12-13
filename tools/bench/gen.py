"""Synthetic Codex history for benchmarks: python gen.py <count> <home-dir>. Fictional text only; files are aged 2 h."""
import os, sys, time
import utils.transport
import utils.session
n, home = int(sys.argv[1]), sys.argv[2]
d = os.path.join(home, "codex", "sessions", "2026", "12")
os.makedirs(d, exist_ok=True)
os.makedirs(os.path.join(home, "claude", "projects"), exist_ok=True)
os.makedirs(os.path.join(home, "proj"), exist_ok=True)
cwd = os.path.join(home, "proj").replace("\\", "\\\\")
old = time.time() - 7200
for i in range(n):
    sid = f"00000000-0000-4000-8000-{i:012d}"
    p = os.path.join(d, f"rollout-x-{sid}.jsonl")
    with open(p, "w", encoding="utf8", newline="\n") as f:
        f.write(f'{{"type":"session_meta","payload":{{"id":"{sid}","cwd":"{cwd}","timestamp":"2026-12-01T10:00:00Z"}}}}\n')
        f.write(f'{{"type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"synthetic zebra{i} task about topic{i % 97}"}}]}}}}\n')
        f.write(f'{{"type":"response_item","payload":{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"answer {i} lorem ipsum dolor"}}]}}}}\n')
    os.utime(p, (old - i, old - i))
cfg = os.path.join(home, "codex").replace("\\", "/")
cl = os.path.join(home, "claude").replace("\\", "/")
with open(os.path.join(home, "config.toml"), "w") as f:
    f.write(f"[agents.codex]\nhome = '{cfg}'\n[agents.claude]\nhome = '{cl}'\n")
print("generated", n)
