"""Conservative enrichment of incomplete, locally validated book metadata."""

import json
import re
import sys
import urllib.parse
import urllib.request

from bibliographic_metadata import folded, isbn_normalize, isbn_valid, validate_filename, PLACEHOLDER, filename_parts, source_candidate, validate_evidence


def isbn_key(value):
    value = isbn_normalize(value)
    if not isbn_valid(value):
        return None
    if len(value) == 10:
        stem = '978' + value[:9]
        return stem + str((-sum(int(c) * (1 if i % 2 == 0 else 3) for i, c in enumerate(stem))) % 10)
    return value


def get_json(url, timeout):
    request = urllib.request.Request(url, headers={'User-Agent': 'rename-ebooks/1.0', 'Accept': 'application/json'})
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.loads(response.read(4 * 1024 * 1024))


def google_books(title, authors, isbn, timeout):
    query = 'isbn:' + isbn if isbn != 'NA' else 'intitle:' + title
    if isbn == 'NA' and authors != 'NA':
        query += ' inauthor:' + authors
    url = 'https://www.googleapis.com/books/v1/volumes?' + urllib.parse.urlencode({'q': query, 'maxResults': 20, 'printType': 'books'})
    for item in get_json(url, timeout).get('items', []):
        info = item.get('volumeInfo', {})
        name = info.get('title', '')
        if info.get('subtitle'):
            name += ': ' + info['subtitle']
        yield dict(title=name, authors=info.get('authors', []), year=info.get('publishedDate', '')[:4],
                   isbns=[x.get('identifier', '') for x in info.get('industryIdentifiers', []) if x.get('type') in ('ISBN_10', 'ISBN_13')],
                   url='https://books.google.com/books?id=' + urllib.parse.quote(item.get('id', '')))


def open_library(title, authors, isbn, timeout):
    if isbn != 'NA':
        key = 'ISBN:' + isbn
        url = 'https://openlibrary.org/api/books?' + urllib.parse.urlencode({'bibkeys': key, 'format': 'json', 'jscmd': 'data'})
        info = get_json(url, timeout).get(key, {})
        if info:
            identifiers = info.get('identifiers', {})
            year = re.search(r'\b\d{4}\b', info.get('publish_date', ''))
            yield dict(title=info.get('title', ''), authors=[a.get('name', '') for a in info.get('authors', [])],
                       year=year[0] if year else '', isbns=identifiers.get('isbn_10', []) + identifiers.get('isbn_13', []), url=url)
        return
    # Work-level search results aggregate editions. They may corroborate
    # authors, but must not supply an edition-specific year or ISBN.
    params = {'title': title, 'limit': 20, 'fields': 'title,author_name,key'}
    if authors != 'NA':
        params['author'] = authors
    url = 'https://openlibrary.org/search.json?' + urllib.parse.urlencode(params)
    for item in get_json(url, timeout).get('docs', []):
        yield dict(title=item.get('title', ''), authors=item.get('author_name', []), year='', isbns=[],
                   url='https://openlibrary.org' + item.get('key', ''))


def crossref(title, authors, isbn, timeout):
    query = isbn if isbn != 'NA' else title + (' ' + authors if authors != 'NA' else '')
    url = 'https://api.crossref.org/works?' + urllib.parse.urlencode({'query.bibliographic': query, 'filter': 'type:book', 'rows': 20})
    for item in get_json(url, timeout).get('message', {}).get('items', []):
        titles = item.get('title', [])
        dates = item.get('published', {}).get('date-parts', [[]])
        yield dict(title=titles[0] if titles else '', authors=[' '.join(filter(None, (a.get('given'), a.get('family')))) for a in item.get('author', [])],
                   year=str(dates[0][0]) if dates and dates[0] else '', isbns=item.get('ISBN', []), url=item.get('URL', url))


def safe_text(value):
    return isinstance(value, str) and bool(value.strip()) and not PLACEHOLDER.fullmatch(value.strip()) and not re.search(r'[\x00-\x1f/\\]', value)


def enrich(candidate, timeout, providers=(open_library, crossref, google_books), verify=False):
    title, authors, year, isbn = validate_filename(candidate)
    if not verify and 'NA' not in (title, authors, year, isbn):
        return candidate
    # A distinctive title alone can recover authors with independent agreement,
    # but cannot establish an edition-specific ISBN or publication year.
    if isbn == 'NA' and (title == 'NA' or (authors == 'NA' and year == 'NA' and len(folded(title).split()) < 3)):
        return candidate
    known_isbn = isbn_key(isbn)
    matches = []
    for provider in providers:
        try:
            for record in provider(title, authors, isbn, timeout):
                remote_title = record['title']
                names = record['authors']
                remote_year = record['year']
                if not safe_text(remote_title) or not isinstance(names, list) or not all(safe_text(n) for n in names):
                    continue
                if title != 'NA' and folded(title) != folded(remote_title):
                    continue
                if authors != 'NA' and (not names or folded(authors) != folded(', '.join(names))):
                    continue
                if year != 'NA' and remote_year and year != remote_year:
                    continue
                keys = {key for value in record['isbns'] if (key := isbn_key(value))}
                if known_isbn and known_isbn not in keys:
                    continue
                if not known_isbn and authors == 'NA' and year != 'NA' and remote_year != year:
                    continue
                matches.append((provider.__name__, record, keys))
        except (OSError, ValueError, TypeError, KeyError, IndexError, AttributeError) as exc:
            print(f'Online metadata: {provider.__name__} unavailable: {exc}', file=sys.stderr)
    if verify:
        matches = [(provider, record, keys) for provider, record, keys in matches if known_isbn or (authors != "NA" and record["authors"]) or (title != "NA" and year != "NA" and record["year"] == year)]
        if not matches or (not known_isbn and len({provider for provider, _, _ in matches}) < 2):
            raise ValueError("No corroborating online catalog record")
        for provider, record, keys in matches:
            print(f"Online metadata: verified matching record from {provider}: {record[chr(117)+chr(114)+chr(108)]}", file=sys.stderr)
    values = [title, authors, year, isbn]
    for i, field in enumerate(('title', 'authors', 'year', 'isbn')):
        if values[i] != 'NA':
            continue
        proposals = {}
        for provider, record, keys in matches:
            # Without an existing ISBN, require edition-level records matching
            # the known year for any proposed ISBN.
            if field == 'isbn':
                if year == 'NA' or record['year'] != year or authors == 'NA':
                    continue
                options = keys
            elif field == 'year':
                if not known_isbn:
                    continue
                options = [record['year']] if re.fullmatch(r'\d{4}', record['year']) else []
            elif field == 'authors':
                options = [', '.join(record['authors'])] if record['authors'] else []
            else:
                options = [record['title']]
            for option in options:
                normalized = folded(option)
                entry = proposals.setdefault(normalized, [option, set(), set()])
                entry[1].add(provider)
                entry[2].add(record['url'])
        if len(proposals) != 1:
            continue
        option, sources, urls = next(iter(proposals.values()))
        if not known_isbn and len(sources) < 2:
            continue
        values[i] = option
        print(f'Online metadata: recovered {field}={option}; sources={", ".join(sorted(urls))}', file=sys.stderr)
    result = f'{values[0]} - {values[1]} ({values[2]}) [{values[3]}]'
    validate_filename(result)
    return result


def recover_source(source_name, packet, extension, timeout, providers=(open_library, crossref, google_books)):
    # The filename supplies search hints, not an accepted final answer.
    candidate = source_candidate(source_name, packet, extension)
    title, authors, year, isbn = filename_parts(candidate)
    prefix = re.match(r'^([0-9]{4}) - (.+)$', title)
    if prefix and prefix[1] == year:
        title = prefix[2]
    candidate = f'{title} - {authors} ({year}) [{isbn}]'
    validate_evidence(candidate, packet, source_name, [])
    return enrich(candidate, timeout, providers, verify=True)


if __name__ == '__main__':
    try:
        print(recover_source(sys.argv[2], sys.argv[3], sys.argv[4], int(sys.argv[5])) if sys.argv[1] == '--recover-source' else enrich(sys.argv[1], int(sys.argv[2])))
    except (ValueError, OSError) as exc:
        print(f'Online metadata: {exc}', file=sys.stderr)
        sys.exit(1)
