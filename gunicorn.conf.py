# Gunicorn loads this file from the backend image's /app working directory.
import gc
import os


def enabled(name):
    return os.environ.get(name, 'true').strip().lower() in ('true', '1', 'yes', 'on')


logger_class = 'utils.download_logging.DownloadLogger'
preload_app = enabled('GUNICORN_PRELOAD_APP')
freeze = preload_app and enabled('GUNICORN_GC_FREEZE')
if freeze:
    # Avoid modifying long-lived shared objects during preloading and worker GC.
    gc.disable()


def when_ready(server):
    if not server.cfg.preload_app:
        return

    import pypinyin  # noqa: F401 - share the dictionary only in Web workers
    from django.db import connections
    from django.urls import resolve

    if enabled('GUNICORN_WARM_URLS'):
        resolve('/api/user/csrf/')  # Import URL modules without running a view.
    connections.close_all()
    if freeze:
        gc.freeze()


def post_fork(server, worker):
    if freeze:
        gc.enable()
