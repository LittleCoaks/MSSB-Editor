"""Build and Play: mssb-mods' build for a checkout, and Dolphin/Rio for any game."""
from __future__ import annotations

from ...disc import current_game
from ...playtest import LOG_LINES, build_project, emulator_state, play, set_emulator
from .. import HttpError, Request, router

_build = {"job": None}   # one build at a time


@router.get(r"/api/emulator")
def get_emulator(req: Request):
    req.json(emulator_state())


@router.post(r"/api/emulator")
def post_emulator(req: Request):
    path = req.q("path") or req.body.decode("utf-8", "replace").strip()
    req.json(set_emulator(path or None))


@router.post(r"/api/play")
def post_play(req: Request):
    req.json(play(current_game()))


@router.post(r"/api/build")
def post_build(req: Request):
    running = _build["job"]
    if running and running.state == "running":
        return req.json({"job": running.id})
    game = current_game()
    if not game.project:
        raise HttpError(400, "only an mssb-mods checkout can be built for now")

    def work(job):
        log = job.fields["log"]

        def line(s: str) -> None:
            log.append(s)
            del log[:-LOG_LINES]
            if s.strip():
                job.set_note(s.strip())
        return build_project(game, line)

    job = req.ctx.jobs.start("build", work, log=[])
    _build["job"] = job
    req.json({"job": job.id})
