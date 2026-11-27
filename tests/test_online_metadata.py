import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import online_metadata as online


def provider(name, *records):
    def lookup(*args):
        return records
    lookup.__name__ = name
    return lookup


def record(**changes):
    result = dict(title='Learn by Doing', authors=['Jane Smith'], year='2024',
    isbns=['9780306406157'], url='https://example.org/book')
    result.update(changes)
    return result


class OnlineMetadataTests(unittest.TestCase):
    def test_complete_metadata_never_queries(self):
        def fail(*args):
            self.fail('Unexpected network lookup')
        candidate = 'Learn by Doing - Jane Smith (2024) [9780306406157]'
        self.assertEqual(online.enrich(candidate, 1, (fail,)), candidate)

    def test_complete_source_requires_online_confirmation(self):
        candidate = "Learn by Doing - Jane Smith (2024) [9780306406157]"
        with self.assertRaises(ValueError):
            online.recover_source(candidate + ".pdf", "", "pdf", 1, ())
        self.assertEqual(online.recover_source(candidate + ".pdf", "", "pdf", 1, (provider("a", record()),)), candidate)
        self.assertEqual(online.recover_source("2024 - " + candidate + ".pdf", "", "pdf", 1, (provider("a", record()),)), candidate)

    def test_exact_isbn_recovers_author_and_year(self):
        candidate = 'Learn by Doing - NA (NA) [9780306406157]'
        self.assertEqual(online.enrich(candidate, 1, (provider('a', record(isbns=['0306406152'])),)),
        'Learn by Doing - Jane Smith (2024) [9780306406157]')

    def test_isbn_requires_two_catalogs_without_known_identifier(self):
        candidate = 'Learn by Doing - Jane Smith (2024) [NA]'
        a = provider('a', record())
        b = provider('b', record(isbns=['0306406152']))
        self.assertEqual(online.enrich(candidate, 1, (a,)), candidate)
        self.assertEqual(online.enrich(candidate, 1, (a, b)), candidate.replace('[NA]', '[9780306406157]'))

    def test_distinctive_title_recovers_only_corroborated_authors(self):
        candidate = 'Learn by Doing - NA (NA) [NA]'
        a = provider('a', record())
        b = provider('b', record(year='2020', isbns=[]))
        self.assertEqual(online.enrich(candidate, 1, (a, b)), 'Learn by Doing - Jane Smith (NA) [NA]')

    def test_conflicting_editions_do_not_supply_isbn(self):
        candidate = 'Learn by Doing - Jane Smith (2024) [NA]'
        a = provider('a', record())
        b = provider('b', record(isbns=['9780131103627']))
        self.assertEqual(online.enrich(candidate, 1, (a, b)), candidate)

    def test_conflicting_title_year_and_author_rejected(self):
        candidate = 'Learn by Doing - NA (2024) [9780306406157]'
        for wrong in (record(title='Different Title'), record(year='2020'), record(isbns=['9780131103627'])):
            self.assertEqual(online.enrich(candidate, 1, (provider('a', wrong),)), candidate)
        self.assertEqual(online.enrich(candidate, 1, (provider('a', record()), provider('b', record(authors=['Other Person'])))), candidate)

    def test_provider_failure_is_nonfatal(self):
        def offline(*args):
            raise TimeoutError('offline')
        candidate = 'Learn by Doing - NA (NA) [9780306406157]'
        self.assertEqual(online.enrich(candidate, 1, (offline,)), candidate)
        self.assertIn('Jane Smith', online.enrich(candidate, 1, (offline, provider('b', record()))))

    def test_open_library_work_results_do_not_supply_edition_data(self):
        with patch.object(online, 'get_json', return_value={'docs': [{'title': 'Learn by Doing', 'author_name': ['Jane Smith'], 'first_publish_year': 2020, 'isbn': ['9780306406157'], 'key': '/works/OL1W'}]}):
            result = list(online.open_library('Learn by Doing', 'NA', 'NA', 1))[0]
            self.assertEqual(result['year'], '')
            self.assertEqual(result['isbns'], [])


if __name__ == '__main__':
    unittest.main()
