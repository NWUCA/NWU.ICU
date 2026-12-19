import re

from django.contrib.postgres.indexes import GinIndex
from django.contrib.postgres.search import SearchVectorField
from django.db import models

from course_assessment.managers import SearchManager, SoftDeleteSearchManager
from user.models import User
from utils.models import SoftDeleteModel


class Semeseter(models.Model):
    """开课学期"""

    name = models.CharField(max_length=20, null=True, blank=True)

    def __str__(self):
        return (self.name or '').strip()


class School(models.Model):
    """院系"""

    name = models.TextField(unique=True)

    def __str__(self):
        return self.name

    def get_name(self):
        return re.sub(r'^\d+', '', self.name)


class Teacher(models.Model):
    name = models.CharField(max_length=20, verbose_name='姓名')
    pinyin = models.CharField(max_length=100, verbose_name='拼音', blank=True)
    search_vector = SearchVectorField(null=True)
    school = models.ForeignKey('School', on_delete=models.CASCADE, verbose_name='院系', null=True)
    created_by = models.ForeignKey(User, on_delete=models.CASCADE, null=True)
    created_time = models.DateTimeField(auto_now_add=True)
    avatar_uuid = models.UUIDField(null=True, blank=True)
    objects = SearchManager()

    def __str__(self):
        return f'{self.name}'

    class Meta:
        ordering = ['school']
        indexes = [
            GinIndex(fields=['search_vector']),
            models.Index(fields=['name']),
            models.Index(fields=['pinyin']),
        ]


class Course(models.Model):
    classification_choices = (
        ('general', '通识'),
        ('pe', '体育'),
        ('english', '英语'),
        ('professional', '专业课'),
        ('politics', '政治'),
        ('required', '必修'),
        ('optional', '选修'),
    )  # 从教务系统导入的课表中只有通识, 必修, 选修三类
    course_code = models.CharField(max_length=30, verbose_name='课程号')
    name = models.CharField(max_length=30, verbose_name='课程名称', db_index=True)
    teachers = models.ManyToManyField(Teacher, db_index=True, related_name='books')
    classification = models.TextField(choices=classification_choices, verbose_name='分类')
    school = models.ForeignKey(School, db_index=True, on_delete=models.CASCADE, verbose_name='院系')
    created_by = models.ForeignKey(User, on_delete=models.CASCADE, null=True)
    created_time = models.DateTimeField(auto_now_add=True)
    semester = models.ManyToManyField(Semeseter, db_index=True, verbose_name="开课学期")
    average_rating = models.FloatField(default=0.0, db_index=True, verbose_name='平均评分', null=True)
    normalized_rating = models.FloatField(default=0.0, db_index=True, verbose_name='归一化平均评分', null=True)
    like_count = models.IntegerField(default=0, db_index=True, verbose_name='推荐')
    dislike_count = models.IntegerField(default=0, db_index=True, verbose_name='不推荐')
    review_count = models.IntegerField(default=0, db_index=True, verbose_name='评价数量')
    last_review_time = models.DateTimeField(null=True)
    pinyin = models.CharField(max_length=100, verbose_name='拼音', blank=True)
    search_vector = SearchVectorField(null=True)
    objects = SearchManager()

    def __str__(self):
        return f"{self.id}-{self.name}-{self.get_teachers()}"

    def get_name(self):
        return self.name.replace('）', ')').replace('（', '(')

    def get_teachers(self):
        return ",".join([t.name for t in self.teachers.all()])

    def get_semester_names(self):
        # Keep historical links intact and reuse prefetched rows.
        return [name for term in self.semester.all() if (name := str(term))]

    def get_semester(self):
        return " ".join(self.get_semester_names())

    def get_classification(self):
        return dict(self.classification_choices).get(self.classification)

    class Meta:
        ordering = ['school']


class Review(SoftDeleteModel):
    DIFFICULTY_CHOICES = [
        (1, '很简单'),
        (2, '较简单'),
        (3, '适中'),
        (4, '较难'),
        (5, '很难'),
    ]
    GRADE_CHOICES = [
        (1, '很严'),
        (2, '偏严'),
        (3, '一般'),
        (4, '偏宽'),
        (5, '很宽'),
    ]
    HOMEWORK_CHOICES = [
        (1, '很少'),
        (2, '较少'),
        (3, '适中'),
        (4, '较多'),
        (5, '很多'),
    ]
    REWARD_CHOICES = [
        (1, '很少'),
        (2, '较少'),
        (3, '一般'),
        (4, '较多'),
        (5, '很多'),
    ]

    source_choice = (('user', '用户生成'),)

    course = models.ForeignKey(Course, on_delete=models.CASCADE)
    content = models.TextField(verbose_name='内容')
    rating = models.SmallIntegerField(verbose_name='打分 (满分 5 分)')
    created_by = models.ForeignKey(User, on_delete=models.CASCADE)
    anonymous = models.BooleanField(verbose_name='匿名评价', default=True)
    create_time = models.DateTimeField(auto_now_add=True)
    modify_time = models.DateTimeField(auto_now=True)
    # 不能使用 create_time 和 modify_time 是否相等来判断是否已编辑
    # 因为在 save model 的时候两者的时间会有微小的差异
    edited = models.BooleanField(verbose_name="已编辑", default=False)
    like_count = models.IntegerField(default=0, verbose_name='点赞')
    dislike_count = models.IntegerField(default=0, verbose_name='点踩')
    difficulty = models.PositiveSmallIntegerField(verbose_name='课程难度', choices=DIFFICULTY_CHOICES)
    grade = models.PositiveSmallIntegerField(verbose_name='给分高低', choices=GRADE_CHOICES)
    homework = models.PositiveSmallIntegerField(verbose_name='作业负担', choices=HOMEWORK_CHOICES)
    reward = models.PositiveSmallIntegerField(verbose_name='收获多少', choices=REWARD_CHOICES)
    source = models.CharField(verbose_name='来源', default='user', max_length=20)
    semester = models.ForeignKey(Semeseter, default=1, on_delete=models.CASCADE, verbose_name="开课学期")
    pinyin = models.TextField(verbose_name='拼音', blank=True)
    search_vector = SearchVectorField(null=True)
    objects = SoftDeleteSearchManager()

    class Meta:
        constraints = [
            models.UniqueConstraint(
                fields=['course', 'created_by'],
                condition=models.Q(is_deleted=False),
                name='unique_review',
            ),
        ]


class ReviewHistory(SoftDeleteModel):
    review = models.ForeignKey(Review, on_delete=models.CASCADE)
    content = models.TextField(verbose_name='内容')
    create_time = models.DateTimeField(auto_now_add=True)


class ReviewReply(SoftDeleteModel):
    review = models.ForeignKey(Review, on_delete=models.CASCADE)
    content = models.TextField()
    create_time = models.DateTimeField(auto_now_add=True)
    created_by = models.ForeignKey(User, on_delete=models.CASCADE)
    like_count = models.IntegerField(default=0, verbose_name='点赞')
    dislike_count = models.IntegerField(default=0, verbose_name='点踩')
    parent = models.ForeignKey('self', on_delete=models.SET_NULL, null=True, related_name='children')


class ReviewAndReplyLike(models.Model):
    review_reply = models.ForeignKey(ReviewReply, on_delete=models.CASCADE, null=True)
    review = models.ForeignKey(Review, on_delete=models.CASCADE)
    create_time = models.DateTimeField(auto_now_add=True)
    created_by = models.ForeignKey(User, on_delete=models.CASCADE)
    like = models.SmallIntegerField(default=1)

    class Meta:
        constraints = [
            models.UniqueConstraint(
                fields=('review', 'created_by'),
                condition=models.Q(review_reply__isnull=True),
                name='unique_review_like_per_user',
            ),
            models.UniqueConstraint(
                fields=('review_reply', 'created_by'),
                condition=models.Q(review_reply__isnull=False),
                name='unique_reply_like_per_user',
            ),
            models.CheckConstraint(
                check=models.Q(like__in=(-1, 1)),
                name='valid_review_reply_like_value',
            ),
        ]


class CourseLike(models.Model):
    course = models.ForeignKey(Course, on_delete=models.CASCADE, null=True)
    create_time = models.DateTimeField(auto_now_add=True)
    created_by = models.ForeignKey(User, on_delete=models.CASCADE)
    like = models.SmallIntegerField(null=True)

    class Meta:
        unique_together = ['course', 'created_by']


class CourseFollow(models.Model):
    course = models.ForeignKey(Course, on_delete=models.CASCADE, null=True)
    user = models.ForeignKey(User, on_delete=models.CASCADE, null=True)
