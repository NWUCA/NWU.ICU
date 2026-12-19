"""Regression checks for query counts on the course and messaging pages."""

from django.db import connection
from django.test.utils import CaptureQueriesContext
from django.urls import reverse
from django.utils import timezone
from rest_framework.test import APITestCase

from common.messaging import mark_conversation_read, send_direct_message
from common.models import Notification
from course_assessment.models import (
    Course,
    Review,
    ReviewAndReplyLike,
    ReviewReply,
    School,
    Semeseter,
)
from test_project.common import create_user


class CourseQueryTests(APITestCase):
    def setUp(self):
        self.author = create_user()
        self.school = School.objects.create(name='Review regression school')
        self.semester = Semeseter.objects.create(name='2026-2027秋季')
        self.client.force_authenticate(self.author)

    def make_review(self, course=None, author=None):
        course = course or Course.objects.create(
            name=f'Course {Course.objects.count()}',
            school=self.school,
            classification='general',
        )
        return Review.objects.create(
            course=course,
            created_by=author or self.author,
            semester=self.semester,
            content='Test review',
            anonymous=False,
            rating=3,
            difficulty=3,
            grade=3,
            homework=3,
            reward=3,
        )

    def test_latest_reviews_load_semesters_with_the_page(self):
        for _ in range(3):
            self.make_review()
        # Count, review page, teachers, and the current user's votes.
        with self.assertNumQueries(4):
            response = self.client.get(reverse('api:latest_review'))
        results = response.data['contents']['results']
        self.assertEqual([row['course']['semester'] for row in results], [self.semester.name] * 3)

    def test_course_search_loads_schools_with_the_page(self):
        for _ in range(3):
            self.make_review()
        # Count, course page, semesters, and teachers.
        with self.assertNumQueries(4):
            response = self.client.post(reverse('api:search'), {'type': 'course', 'keyword': 'Course'})
        results = response.data['contents']['search_result']
        self.assertEqual([row['school'] for row in results], [self.school.get_name()] * 3)

    def test_course_list_counts_the_filtered_page_only_once(self):
        for _ in range(3):
            self.make_review()
        Course.objects.create(name='Other', school=self.school, classification='pe')
        # One pagination count, the page, semesters and teachers.
        with self.assertNumQueries(4):
            response = self.client.get(
                reverse('api:course_list'), {'course_type': 'general', 'pageSize': 2}
            )
        contents = response.data['contents']
        self.assertEqual(contents['count'], 3)
        self.assertEqual(contents['max_page'], 2)
        self.assertEqual(len(contents['results']), 2)

    def test_course_reply_previews_are_bounded_per_review_with_constant_query_count(self):
        other = create_user(username='other', email='other@example.com')
        first = self.make_review()
        second = self.make_review(course=first.course, author=other)
        replies = ReviewReply.all_objects.bulk_create(
            [
                ReviewReply(review=first, created_by=self.author, content=str(i), is_deleted=(i == 0))
                for i in range(21)
            ]
        )
        parent = ReviewReply.objects.create(review=second, created_by=other, content='parent')
        child = ReviewReply.objects.create(
            review=second, created_by=other, content='child', parent=parent
        )
        ReviewAndReplyLike.objects.create(review=second, created_by=self.author, like=1)
        ReviewAndReplyLike.objects.create(
            review=second, review_reply=child, created_by=self.author, like=-1
        )
        url = reverse('api:course', args=[first.course_id])
        with CaptureQueriesContext(connection) as one_review:
            self.client.get(url, {'pageSize': 1})
        with self.assertNumQueries(len(one_review)):
            response = self.client.get(url, {'pageSize': 2})
        rows = {row['id']: row for row in response.data['contents']['reviews']['results']}
        preview = rows[first.pk]
        self.assertEqual(preview['reply_count'], 21)
        self.assertEqual([r['id'] for r in preview['reply']], [r.pk for r in replies[:20]])
        self.assertEqual(preview['reply_next_cursor'], replies[19].pk)
        self.assertEqual(preview['reply'][0]['content'], '内容已删除')
        preview = rows[second.pk]
        self.assertEqual(preview['reply_count'], 2)
        self.assertIsNone(preview['reply_next_cursor'])
        self.assertEqual(preview['like']['user_option'], 1)
        self.assertEqual(preview['reply'][1]['parent'], parent.pk)
        self.assertEqual(preview['reply'][1]['like']['user_option'], -1)


class MessageQueryTests(APITestCase):
    def test_unread_counts_use_each_chat_watermark_and_group_notifications(self):
        recipient = create_user()
        alice = create_user(username='message_alice', email='alice@example.com')
        charlie = create_user(username='message_charlie', email='charlie@example.com')
        send_direct_message(charlie, recipient, 'still unread')
        read = send_direct_message(alice, recipient, 'already read')
        mark_conversation_read(read.conversation, recipient, read.pk)
        send_direct_message(recipient, alice, 'outgoing')
        send_direct_message(charlie, recipient, 'also unread')
        send_direct_message(alice, charlie, 'unrelated')
        for index, kind in enumerate(['like', 'like', 'reply', 'system']):
            Notification.objects.create(
                recipient=recipient,
                kind=kind,
                dedupe_key=f'notice-{index}',
                read_at=timezone.now() if kind == 'system' else None,
            )
        Notification.objects.create(recipient=alice, kind='reply', dedupe_key='other-user')

        self.client.force_authenticate(recipient)
        with self.assertNumQueries(2):
            counts = self.client.get(reverse('api:unread_message')).data['contents']
        self.assertEqual(
            counts,
            {
                'unread': {'user': 2, 'system': 0, 'like': 2, 'reply': 1},
                'total': 5,
            },
        )

        # Pagination count, the page of conversations and their grouped unread counts.
        with self.assertNumQueries(3):
            page = self.client.get(reverse('api:check_all_message', args=['user'])).data['contents']
        self.assertEqual(
            {item['chatter']['id']: item['unread_count'] for item in page['results']},
            {alice.id: 0, charlie.id: 2},
        )
