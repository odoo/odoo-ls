import sys

# `only_on_an_exiting_path` is bound only in a body that always raises, so it is not bound at
# the end of this file and resolves to nothing there.
if sys.platform == "no_such_platform":
    only_on_an_exiting_path = 1
    raise RuntimeError("unreachable")

bound_normally = 1
