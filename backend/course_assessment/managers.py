import html
import re

from django.contrib.postgres.search import SearchQuery, SearchVector, TrigramSimilarity
from django.core.paginator import EmptyPage, PageNotAnInteger, Paginator
from django.db import models
from django.utils.html import strip_tags

from utils.models import SoftDeleteManager

from .pinyin import get_backend, to_pinyin


def get_search_display_text(content):
    """Match the plain-text representation rendered by the search result card."""
    content_with_image_labels = re.sub(r'<img\b[^>]*>', '[图片]\n', content, flags=re.IGNORECASE)
    return html.unescape(strip_tags(content_with_image_labels))


def get_search_highlight_ranges(content, query):
    """Return character ranges matched by either the original query or its pinyin."""
    if not content or not query:
        return []
    return get_backend().get_search_highlight_ranges(content, query)


class SearchModuleErrorException(Exception):
    def __init__(self, message="There is an error"):
        self.message = message
        super().__init__(self.message)


class SearchQuerySet(models.QuerySet):
    def search(self, query, query_table_name, select_related_fields=None, prefetch_related_fields=None):
        pinyin_query = to_pinyin(query)
        vector = SearchVector(query_table_name, weight='A') + SearchVector('pinyin', weight='B')
        search_query = SearchQuery(query) | SearchQuery(pinyin_query)
        name_field = f"{query_table_name}__icontains"
        queryset = (
            self.annotate(search=vector)
            .filter(
                models.Q(search=search_query)
                | models.Q(**{name_field: query})
                | models.Q(pinyin__icontains=pinyin_query)
            )
            .annotate(
                rank=TrigramSimilarity(query_table_name, query)
                + TrigramSimilarity('pinyin', pinyin_query)
            )
            .order_by('-rank', 'pk')
        )

        if select_related_fields:
            queryset = queryset.select_related(*select_related_fields)
        if prefetch_related_fields:
            queryset = queryset.prefetch_related(*prefetch_related_fields)

        return queryset


class SearchManager(models.Manager):
    def get_queryset(self):
        return SearchQuerySet(self.model, using=self._db)

    def search(
        self,
        query,
        page_size=10,
        current_page=1,
        select_related_fields=None,
        prefetch_related_fields=None,
    ):
        query_model_table_name_dict = {'course': 'name', 'teacher': 'name', 'review': 'content'}
        query_table_name = query_model_table_name_dict.get(self.model._meta.model_name, None)
        if query_table_name is None:
            raise SearchModuleErrorException('Invalid module')
        search_results = self.get_queryset().search(
            query, query_table_name, select_related_fields, prefetch_related_fields
        )
        paginator = Paginator(search_results, page_size)
        try:
            paginated_results = paginator.page(current_page)
        except PageNotAnInteger:
            paginated_results = paginator.page(1)
        except EmptyPage:
            paginated_results = paginator.page(paginator.num_pages)

        return {
            'results': list(paginated_results),
            'total_pages': paginator.num_pages,
            'current_page': paginated_results.number,
            'has_next': paginated_results.has_next(),
            'has_previous': paginated_results.has_previous(),
            'total_count': paginator.count,
        }


class SoftDeleteSearchManager(SoftDeleteManager, SearchManager):
    def get_queryset(self):
        queryset = super().get_queryset()
        return queryset
