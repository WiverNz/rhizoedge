"""A non-blocking exclusive file lock for Linux and Windows.

Linux keeps `fcntl.flock`, unchanged: the lock belongs to the open file
description, so a child that inherits the descriptor holds it too. Windows has
no flock; there `msvcrt.locking` locks the first byte for this process's handle,
and closing that handle releases it.
"""
import os

try:
    import fcntl
except ImportError:  # Windows
    fcntl = None
    import msvcrt


def try_lock(target):
    """Locks an open file or descriptor. False if somebody else holds the lock."""
    fd = target if isinstance(target, int) else target.fileno()
    if fcntl is not None:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        return True
    os.lseek(fd, 0, os.SEEK_SET)
    try:
        msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
    except OSError:
        return False
    return True
