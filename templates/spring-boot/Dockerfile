# SPDX-License-Identifier: Apache-2.0
FROM maven:3-eclipse-temurin-21 AS build
WORKDIR /app
COPY pom.xml .
RUN mvn -B -q dependency:go-offline
COPY src src
RUN mvn -B -q package -DskipTests && mv target/shop-1.0.jar /app.jar

FROM eclipse-temurin:21-jre AS app
COPY --from=build /app.jar /app.jar
USER 10001
CMD ["java", "-jar", "/app.jar"]

FROM build AS test
CMD ["mvn", "-B", "-q", "test"]
