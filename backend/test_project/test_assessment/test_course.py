import re
from datetime import date
from types import SimpleNamespace
from unittest.mock import patch

from django.core.management import CommandError, call_command
from django.db import IntegrityError
from django.test import TestCase, override_settings
from django.urls import reverse
from rest_framework.exceptions import ValidationError
from rest_framework.test import APIClient, APITestCase

from course_assessment.models import Course, Review, School, Semeseter, Teacher
from course_assessment.serializer import AddCourseSerializer
from test_project.common import create_user, login_user


class SemesterUpdateTests(TestCase):
    def update_semesters(self, month=7, start_year=2025):
        with patch('course_assessment.management.commands.update_semester.date') as clock:
            clock.today.return_value = date(2026, month, 1)
            call_command('update_semester', start_year=start_year)

    def test_backfill_preserves_ids_custom_names_and_course_links(self):
        custom = Semeseter.objects.create(name='2024-2025 夏季')
        autumn = Semeseter.objects.create(name='2026-秋')
        spring = Semeseter.objects.create(name='2025-春')
        course = Course.objects.create(
            name='历史课程',
            course_code='A',
            classification='general',
            school=School.objects.create(name='学院'),
        )
        course.semester.add(custom, autumn)
        original = [(term.pk, term.name) for term in (custom, autumn, spring)]

        self.update_semesters(start_year=2026)
        self.update_semesters(start_year=2025)
        rows = list(Semeseter.objects.order_by('pk').values_list('pk', 'name'))
        self.assertEqual(rows[:3], original)
        self.assertEqual([name for _, name in rows[3:]], ['2026-春', '2025-秋'])
        self.assertEqual(list(course.semester.order_by('pk').values_list('pk', 'name')), original[:2])
        self.update_semesters(start_year=2025)
        self.assertEqual(list(Semeseter.objects.order_by('pk').values_list('pk', 'name')), rows)

    def test_only_adds_spring_in_march_and_autumn_in_july(self):
        expected = ['2025-春', '2025-秋']
        for month in (2, 3, 6, 7):
            with self.subTest(month=month):
                if month == 3:
                    expected.append('2026-春')
                if month == 7:
                    expected.append('2026-秋')
                self.update_semesters(month=month)
                self.assertEqual(
                    list(Semeseter.objects.order_by('pk').values_list('name', flat=True)), expected
                )

    def test_invalid_start_year_leaves_existing_semesters_unchanged(self):
        term = Semeseter.objects.create(name='保留学期')
        for year in (0, -1, 2027):
            with self.subTest(year=year), self.assertRaises(CommandError):
                self.update_semesters(start_year=year)
        self.assertEqual(list(Semeseter.objects.values_list('pk', 'name')), [(term.pk, term.name)])

    def test_insert_failure_rolls_back_the_whole_backfill(self):
        def fail_after_first(terms):
            terms[0].save()
            raise IntegrityError('Simulated interrupted backfill')

        with patch.object(Semeseter.objects, 'bulk_create', side_effect=fail_after_first):
            with self.assertRaises(IntegrityError):
                self.update_semesters()
        self.assertFalse(Semeseter.objects.exists())


@override_settings(DEBUG=True)
class CourseTests(APITestCase):
    fixtures = ['school_initial_data.json']

    def setUp(self):
        call_command('flush', '--noinput')
        call_command('loaddata', 'school_initial_data.json')
        call_command('update_semester', start_year=2017)
        self.client = APIClient()
        self.user = create_user(is_active=True)
        login_user(self.client)
        self.add_teacher_url = reverse('api:add_teacher')
        self.add_course_url = reverse('api:add_course')
        self.course_like_url = reverse('api:course_like')
        self.course_list_url = reverse('api:course_list')
        self.school_list_url = reverse('api:school')

    def test_unnamed_semesters_keep_their_links_but_are_not_listed_as_choices(self):
        named = Semeseter.objects.get(name='2017-春')
        hidden = [Semeseter.objects.create(name=name) for name in (None, '', ' \t')]
        teacher = Teacher.objects.create(name='教师', school_id=1)
        course = Course.objects.create(name='历史课程', school_id=1, classification='general')
        course.teachers.add(teacher)
        Review.objects.create(
            course=course,
            created_by=self.user,
            semester=hidden[0],
            content='历史评价',
            rating=4,
            difficulty=3,
            grade=3,
            homework=3,
            reward=3,
        )
        course.semester.add(named, *hidden)
        call_command('update_semester')

        choices = self.client.get(reverse('api:semester')).json()['contents']
        self.assertEqual(choices[str(named.id)], named.name)
        for term in hidden:
            self.assertNotIn(str(term.id), choices)
            self.assertEqual(course.semester.get(pk=term.id).name, term.name)

        listing = self.client.get(self.course_list_url).data['contents']['results']
        self.assertEqual(listing[0]['semester'], named.name)
        teacher_data = self.client.get(reverse('api:teacher', args=[teacher.id])).data['contents']
        self.assertEqual(teacher_data['course_list'][0]['course']['semester'], named.name)
        detail = self.client.get(reverse('api:course', args=[course.id])).data['contents']
        self.assertEqual(detail['semester'], [named.name])
        self.assertEqual(detail['reviews']['facets']['semesters'], [])
        self.assertEqual(detail['reviews']['results'][0]['semester'], '')
        self.assertEqual(detail['request_user_review']['semester'], hidden[0].id)
        timeline = self.client.get(reverse('api:latest_review')).data['contents']['results']
        self.assertEqual(timeline[0]['course']['semester'], '')

    def test_add_teacher(self):
        teacher_name = 'testTeacher'
        teacher_response = self.client.post(
            self.add_teacher_url, data={'name': teacher_name, 'school': 1}
        )
        teacher_id = teacher_response.data['contents']['teacher_id']
        self.assertEqual(Teacher.objects.get(id=teacher_id).name, teacher_name)

    def test_teacher_directory_includes_teachers_without_a_school(self):
        assigned = Teacher.objects.create(name='有学院', school_id=1)
        unassigned = Teacher.objects.create(name='无学院')
        response = self.client.get(self.add_teacher_url)
        self.assertEqual(response.status_code, 200)
        schools = {item['id']: item['school'] for item in response.data['contents']['results']}
        self.assertEqual(schools, {assigned.id: assigned.school.get_name(), unassigned.id: None})

    def test_teacher_responses_do_not_expose_avatar(self):
        teacher_response = self.client.post(
            self.add_teacher_url,
            data={'name': 'testTeacher', 'school': 1},
        )
        teacher_id = teacher_response.data['contents']['teacher_id']

        teacher_list_response = self.client.get(self.add_teacher_url)
        teacher_item = teacher_list_response.data['contents']['results'][0]
        self.assertNotIn('avatar', teacher_item)
        self.assertNotIn('avatar_uuid', teacher_item)

        teacher_detail_response = self.client.get(reverse('api:teacher', args=[teacher_id]))
        teacher_info = teacher_detail_response.data['contents']['teacher_info']
        self.assertNotIn('avatar', teacher_info)
        self.assertNotIn('avatar_uuid', teacher_info)

    def test_add_course(self):
        self.test_add_teacher()
        course_data = {"name": "testCourse", "school": 1, "classification": "general", "teacher_id": 1}
        course_response = self.client.post(self.add_course_url, data=course_data)
        course_id = course_response.data['contents']['course_id']
        self.assertEqual(Course.objects.get(id=course_id).name, course_data['name'])
        self.assertEqual(Course.objects.get(id=course_id).classification, course_data['classification'])
        self.assertEqual(
            list(Course.objects.get(id=course_id).teachers.values_list('id', flat=True)), [1]
        )

    def multi_teacher_course_data(self):
        first = Teacher.objects.create(name='第一位教师', school_id=1)
        second = Teacher.objects.create(name='第二位教师', school_id=2)
        return {
            'name': '多教师课程',
            'school': 1,
            'classification': 'general',
            'teacher_ids': [first.id, second.id],
        }

    def test_add_course_with_multiple_teachers(self):
        data = self.multi_teacher_course_data()
        response = self.client.post(self.add_course_url, data=data, format='json')

        self.assertEqual(response.status_code, 200)
        course = Course.objects.get(id=response.data['contents']['course_id'])
        self.assertEqual(set(course.teachers.values_list('id', flat=True)), set(data['teacher_ids']))
        self.assertEqual(course.created_by, self.user)
        for teacher_id in data['teacher_ids']:
            detail = self.client.get(reverse('api:teacher', args=[teacher_id]))
            self.assertEqual(
                [item['course']['id'] for item in detail.data['contents']['course_list']], [course.id]
            )

    def test_add_course_deduplicates_teacher_ids(self):
        data = self.multi_teacher_course_data()
        data['teacher_ids'] += data['teacher_ids']
        response = self.client.post(self.add_course_url, data=data, format='json')

        self.assertEqual(response.status_code, 200)
        course = Course.objects.get(id=response.data['contents']['course_id'])
        self.assertEqual(set(course.teachers.values_list('id', flat=True)), set(data['teacher_ids']))

    def test_add_course_rejects_missing_teachers_without_creating_course(self):
        data = self.multi_teacher_course_data()
        data['teacher_ids'].append(max(data['teacher_ids']) + 1)
        response = self.client.post(self.add_course_url, data=data, format='json')

        self.assertEqual(response.status_code, 400)
        self.assertEqual(response.data['errors'][0]['field'], 'teacher')
        self.assertEqual(response.data['errors'][0]['err_code'], 'teacher_not_exist')
        self.assertFalse(Course.objects.exists())

    def test_add_course_rejects_both_teacher_fields(self):
        data = self.multi_teacher_course_data()
        data['teacher_id'] = data['teacher_ids'][0]
        response = self.client.post(self.add_course_url, data=data, format='json')

        self.assertEqual(response.status_code, 400)
        self.assertEqual(response.data['errors'][0]['field'], 'teacher')
        self.assertFalse(Course.objects.exists())

    def test_add_course_requires_at_least_one_teacher(self):
        data = self.multi_teacher_course_data()
        data.pop('teacher_ids')
        response = self.client.post(self.add_course_url, data=data, format='json')

        self.assertEqual(response.status_code, 400)
        self.assertEqual(response.data['errors'][0]['field'], 'teacher')
        self.assertFalse(Course.objects.exists())

    def test_add_course_rejects_invalid_teacher_lists_with_api_error_envelope(self):
        data = self.multi_teacher_course_data()
        invalid_lists = [[], None, 1, '1,2', [None], ['not-an-id'], [1.5], [True], [{}], [[1]]]
        for teacher_ids in invalid_lists:
            with self.subTest(teacher_ids=teacher_ids):
                response = self.client.post(
                    self.add_course_url,
                    data={**data, 'teacher_ids': teacher_ids},
                    format='json',
                )
                self.assertEqual(response.status_code, 400)
                self.assertEqual(response.data['errors'][0]['field'], 'teacher_ids')
                self.assertTrue(response.data['errors'][0]['err_msg'])
                self.assertFalse(Course.objects.exists())

    def test_course_creation_rolls_back_if_teacher_relations_fail(self):
        data = self.multi_teacher_course_data()
        with patch.object(
            Course.teachers.related_manager_cls, 'add', side_effect=RuntimeError('relation failure')
        ):
            with self.assertRaisesRegex(RuntimeError, 'relation failure'):
                self.client.post(self.add_course_url, data=data, format='json')
        self.assertFalse(Course.objects.exists())

    def test_course_creation_does_not_omit_teacher_deleted_after_validation(self):
        data = self.multi_teacher_course_data()
        serializer = AddCourseSerializer(
            data=data, context={'request': SimpleNamespace(user=self.user)}
        )
        self.assertTrue(serializer.is_valid(), serializer.errors)
        Teacher.objects.get(id=data['teacher_ids'][1]).delete()

        with self.assertRaises(ValidationError):
            serializer.save()
        self.assertFalse(Course.objects.exists())

    def test_course_like(self):
        self.test_add_teacher()
        course_data = {"name": "testCourse", "school": 1, "classification": "general", "teacher_id": 1}
        course_response = self.client.post(self.add_course_url, data=course_data)
        course_id = course_response.data['contents']['course_id']
        course_like_data = {"course_id": course_id, "like": "1"}

        course_like_response = self.client.post(self.course_like_url, data=course_like_data)
        self.assertEqual(course_like_response.data['contents']['like']['like'], 1)
        self.assertEqual(course_like_response.data['contents']['like']['dislike'], 0)
        course_like_response = self.client.post(self.course_like_url, data=course_like_data)
        self.assertEqual(course_like_response.data['contents']['like']['like'], 0)  # 重新点赞会取消上次的点赞
        self.assertEqual(course_like_response.data['contents']['like']['dislike'], 0)

        course_like_data['like'] = '-1'
        course_like_response = self.client.post(self.course_like_url, data=course_like_data)
        self.assertEqual(course_like_response.data['contents']['like']['like'], 0)
        self.assertEqual(course_like_response.data['contents']['like']['dislike'], 1)
        course_like_response = self.client.post(self.course_like_url, data=course_like_data)
        self.assertEqual(course_like_response.data['contents']['like']['like'], 0)
        self.assertEqual(course_like_response.data['contents']['like']['dislike'], 0)

    def test_course_list(self):
        self.test_add_course()
        course_list_response = self.client.get(self.course_list_url)
        self.assertEqual(len(course_list_response.data['contents']['results']), 1)
        self.assertEqual(course_list_response.data['contents']['count'], 1)
        course_list_response = self.client.get(self.course_list_url + '?course_type=pe')
        self.assertEqual(len(course_list_response.data['contents']['results']), 0)
        self.assertEqual(course_list_response.data['contents']['count'], 0)

    def test_school_list_sorts_numeric_prefix_and_preserves_other_order(self):
        response = self.client.get(self.school_list_url)
        schools = response.data['contents']['schools']

        self.assertEqual(response.status_code, 200)
        self.assertEqual(
            schools[0],
            {
                'id': 2,
                'name': '101文学院',
            },
        )

        numbered_schools = [school for school in schools if re.match(r'^\d+', school['name'])]
        self.assertEqual(
            [int(re.match(r'^\d+', school['name']).group()) for school in numbered_schools],
            sorted(int(re.match(r'^\d+', school['name']).group()) for school in numbered_schools),
        )

        unnumbered_school_ids = [
            school['id'] for school in schools if not re.match(r'^\d+', school['name'])
        ]
        self.assertEqual(
            unnumbered_school_ids,
            sorted(unnumbered_school_ids),
        )
