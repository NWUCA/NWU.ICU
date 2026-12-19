from datetime import timedelta
from types import SimpleNamespace

from gunicorn.glogging import SafeAtoms

from utils.download_logging import DownloadLogger


def rendered_log(path, referer):
    logger = object.__new__(DownloadLogger)
    env = {
        'PATH_INFO': path,
        'RAW_URI': path + '?access=SECRET',
        'QUERY_STRING': 'access=SECRET',
        'REQUEST_METHOD': 'GET',
        'SERVER_PROTOCOL': 'HTTP/1.1',
        'REMOTE_ADDR': 'private-address',
        'HTTP_REFERER': referer,
        'HTTP_USER_AGENT': 'sensitive-agent',
    }
    atoms = logger.atoms(
        SimpleNamespace(status='206 Partial Content', sent=40, headers=[]),
        [('Authorization', 'secret-cookie')],
        env,
        timedelta(milliseconds=30),
    )
    return '%(r)s %(s)s %(b)s %(h)s %(f)s %(a)s %(q)s %({authorization}i)s' % SafeAtoms(atoms)


def test_download_access_log_omits_raw_atoms():
    for path in ('/api/resources/file/legacy/', '/api/resources/archives/private-receipt/download/'):
        assert rendered_log(path, 'private-referrer') == 'GET resource-transfer 206 40 - - - - -'


def test_other_route_does_not_log_a_download_referrer():
    log = rendered_log('/api/user/csrf/', 'https://host/api/resources/file/?path=private-name')
    assert 'private-name' not in log
    assert '/api/user/csrf/' in log
