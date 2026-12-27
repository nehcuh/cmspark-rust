"""Create thirteen dated deliveries in the closed, isolated Windows QA profile.

uv run --no-project python desktop/tests/integration/installed-inbox.py <qa-db>
Use the disposable fixture profile with no jobs. Start the installed app,
open 待核对, go to 最早, read G800 and mark it read. Expect 12 items on
three pages and an intact original receipt. No model or browser is needed.
Add --missed to include an overdue single appointment on plan 3. It must
show the missed window on startup without attempting a catch-up request.
"""

import json
import os
import sqlite3
import sys
import time
from pathlib import Path

p = Path(sys.argv[1]).resolve()
temp = Path(os.environ["TEMP"]).resolve()
if not (
    p.parent.parent.parent.parent == temp
    and p.parent.parent.parent.name.startswith("CMspark QA 20261227 p14")
    and p.name == "conversations.sqlite3"
):
    sys.exit("Only the TEMP/p14 isolated installed test workspace is allowed.")
with sqlite3.connect(p.as_uri() + "?mode=rw", uri=True) as c:
    c.execute("pragma foreign_keys=on")
    if c.execute("select count(*) from native_jobs").fetchone() != (0,):
        sys.exit("An empty test job history is required.")
    now = int(time.time())
    for i in range(13):
        # Include a previous calendar year to exercise the full date.
        date = now - 86400 * (370 if i == 0 else 12 - i) - 600
        name = ["青松周报", "白帆复盘", "春季出行"][i % 3] + f"第{i + 1:02}期"
        plan = c.execute(
            "insert into native_jobs(kind,started,state,file) values('Plan',?,'done','')",
            (date - 60,),
        ).lastrowid
        c.execute(
            "insert into native_plans values(?,1,?)",
            (
                plan,
                json.dumps(
                    {
                        "goal": name,
                        "steps": [{"text": "复核行程", "evidence": None}],
                        "finished": False,
                    }
                ),
            ),
        )
        c.execute(
            "insert into delivery_methods values(?,?)",
            (
                plan,
                json.dumps(
                    {
                        "name": name,
                        "instruction": "只回复车次核验结果 P14",
                        "links": [],
                        "rolling": False,
                        "source_taints": 1,
                    }
                ),
            ),
        )
        job = c.execute(
            "insert into native_jobs(kind,parent,started,state,file) values('Draft',?,?,'done','')",
            (plan, date),
        ).lastrowid
        c.execute(
            "insert into native_schedule_runs values(?,?,1,?,1)",
            (job, plan, date if i % 2 == 0 else None),
        )
        c.execute(
            "insert into native_schedule_outputs values(?,0,?)",
            (job, f"交付 {i + 1:02} · 核对车次 G{800 + i}"),
        )
        c.execute("insert into native_schedule_run_taints values(?,1)", (job,))
    if "--missed" in sys.argv[2:]:
        c.execute(
            "insert into native_schedules(plan,revision,due,token,state) values(3,1,?,?,'waiting')",
            ((now // 60 - 10) * 60, "p14-synthetic-missed"),
        )
    print(
        c.execute(
            "select count(*),min(job),max(job) from native_schedule_runs"
        ).fetchall()
    )
