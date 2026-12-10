"""Keep the redundant Gunicorn download access log free of URLs and identities."""

from gunicorn.glogging import Logger


class DownloadLogger(Logger):
    def atoms(self, resp, req, environ, request_time):
        atoms = super().atoms(resp, req, environ, request_time)
        path = environ.get('PATH_INFO', '')
        prefixes = ('/api/resources/file', '/api/resources/archives')
        if any(path == p or path.startswith(p + '/') for p in prefixes):
            method = atoms['m'] if atoms['m'] in ('GET', 'POST', 'HEAD') else 'other'
            # Gunicorn substitutes '-' for missing atoms. Do not include headers,
            # query strings, archive IDs, environment variables or request targets.
            safe = {k: atoms[k] for k in ('t', 's', 'b', 'B', 'T', 'D', 'M', 'L', 'p')}
            safe.update(m=method, r=f'{method} resource-transfer')
            return safe
        if any(p in atoms['f'] for p in prefixes):
            atoms['f'] = atoms['{referer}i'] = '-'
        return atoms
