from .alias import Checked
from .base import Dog, Puppy

at_module_level = Puppy()
if isinstance(at_module_level, Checked):
    at_module_level


def narrowed(a: Puppy):
    if isinstance(a, Checked):
        a


def kept(b):
    if isinstance(b, Dog):
        b


def outer_fn():
    def nested_fn(g: Puppy):
        if isinstance(g, Checked):
            g


def outer_cls():
    class Mid:
        def inner():
            e = Puppy()
            if isinstance(e, Checked):
                e
