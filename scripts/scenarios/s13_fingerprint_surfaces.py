"""Which fingerprint surfaces of a Camoufox profile are its own, read from two profiles side by side.

The audio isolation check passed on 156 but fails on 159, where audio:seed
was removed. Measure each surface both across profiles and across restarts.
"""
from scn import *
wait_api()

def surfaces(started):
    out = subprocess.run(["node", "bidi-eval.mjs", started["ws_endpoint"], "https://example.com", "fingerprint-surfaces.js", "5000"], cwd=HERE, capture_output=True, text=True, timeout=120)
    return json.loads(out.stdout) if out.stdout.strip().startswith("{") else {"error": (out.stdout + out.stderr)[-300:]}

RANDOMIZED = ("canvasToDataURL", "canvasToBlob", "webglToDataURL")
MACHINE = ("canvasGetImageData", "webglReadPixels", "clientRects", "textWidth")
created = []
try:
    a = create("S13 first", "win"); created.append(a)
    b = create("S13 second", "win"); created.append(b)
    read = {}
    for uuid, label in ((a, "first"), (b, "second"), (a, "restart")):
        status, st = start(uuid)
        check(f"{label}: starts", status == 200, str(status))
        if status != 200:
            break
        try:
            time.sleep(4)
            fp = surfaces(st)
            check_firefox_version(label, fp, camoufox_major(uuid))
            required = RANDOMIZED + MACHINE + ("audioSamples", "canvasToDataURLAgain")
            missing = [key for key in required if fp.get(key) is None]
            check(f"{label}: complete measurement", not missing, ", ".join(missing))
            if missing:
                break
            check(f"{label}: same canvas twice on one page", fp["canvasToDataURL"] == fp["canvasToDataURLAgain"])
            read[label] = fp
        finally:
            check(f"{label}: stopped", stop(uuid)[0] == 200)
    if len(read) == 3:
        first, second, again = read["first"], read["second"], read["restart"]
        for key in RANDOMIZED + MACHINE + ("audioSamples",):
            distinct = first[key] != second[key]
            stable = first[key] == again[key]
            note(f"{key}: {'different' if distinct else 'same'} across profiles, {'stable' if stable else 'changed'} after restart")
            if key in RANDOMIZED or key == "audioSamples":
                check(f"{key}: differs across profiles", distinct)
            if key == "audioSamples":
                check("audio: stable after restart", stable)
finally:
    for u in created: stop(u)
    time.sleep(2)
    if created: delete(*created)
sys.exit(0 if summary() else 1)
