import sys, time
sys.path.insert(0, sys.argv[1])
import app.main as m
orig = m.build_database
def slow(*a, **k):
    time.sleep(2.0)
    return orig(*a, **k)
m.build_database = slow
sys.exit(m.main(["--no-browser"]))
